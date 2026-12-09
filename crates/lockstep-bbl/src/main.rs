//! Pure-Rust Betaflight `.bbl`/`.bfl` decoder exporting real physical quadcopter
//! gyro, setpoint, RC commands, motor telemetry, and STM32 `dt_us` timing jitter.

use blackbox_log::event::Event;
use blackbox_log::frame::{Frame, MainValue};
use blackbox_log::prelude::*;
use blackbox_log::units::si::angular_velocity::radian_per_second;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

const DEG_TO_RAD: f32 = core::f32::consts::PI / 180.0;

struct FieldMap {
    gyro: [Option<usize>; 3],
    setpoint: [Option<usize>; 3],
    rc_cmd: [Option<usize>; 4],
    motor: [Option<usize>; 4],
}

impl FieldMap {
    fn from_headers(headers: &blackbox_log::Headers<'_>) -> Self {
        let mut m = Self {
            gyro: [None; 3],
            setpoint: [None; 3],
            rc_cmd: [None; 4],
            motor: [None; 4],
        };
        for (idx, def) in headers.main_frame_def().iter().enumerate() {
            match def.name {
                "gyroADC[0]" => m.gyro[0] = Some(idx),
                "gyroADC[1]" => m.gyro[1] = Some(idx),
                "gyroADC[2]" => m.gyro[2] = Some(idx),
                "setpoint[0]" => m.setpoint[0] = Some(idx),
                "setpoint[1]" => m.setpoint[1] = Some(idx),
                "setpoint[2]" => m.setpoint[2] = Some(idx),
                "rcCommand[0]" => m.rc_cmd[0] = Some(idx),
                "rcCommand[1]" => m.rc_cmd[1] = Some(idx),
                "rcCommand[2]" => m.rc_cmd[2] = Some(idx),
                "rcCommand[3]" => m.rc_cmd[3] = Some(idx),
                "motor[0]" => m.motor[0] = Some(idx),
                "motor[1]" => m.motor[1] = Some(idx),
                "motor[2]" => m.motor[2] = Some(idx),
                "motor[3]" => m.motor[3] = Some(idx),
                _ => {}
            }
        }
        m
    }
}

fn val_as_f32(v: MainValue) -> f32 {
    match v {
        MainValue::Rotation(r) => r.get::<radian_per_second>() as f32,
        MainValue::Signed(s) => s as f32,
        MainValue::Unsigned(u) => u as f32,
        _ => 0.0,
    }
}

fn parse_motor_bounds(headers: &blackbox_log::Headers<'_>) -> (f32, f32) {
    if let Some(s) = headers.unknown().get("motorOutput") {
        let mut it = s.split(',');
        if let (Some(a), Some(b)) = (it.next(), it.next())
            && let (Ok(lo), Ok(hi)) = (a.trim().parse::<f32>(), b.trim().parse::<f32>())
            && hi > lo + 10.0
        {
            return (lo, hi);
        }
    }
    let lo = headers
        .unknown()
        .get("minthrottle")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .unwrap_or(1070.0);
    let hi = headers
        .unknown()
        .get("maxthrottle")
        .and_then(|s| s.trim().parse::<f32>().ok())
        .unwrap_or(2000.0);
    if hi > lo + 10.0 { (lo, hi) } else { (0.0, 2047.0) }
}

fn extract_original_header(bytes: &[u8], prefix: &[u8]) -> Option<String> {
    let pos = bytes.windows(prefix.len()).position(|w| w == prefix)?;
    let rest = &bytes[pos + prefix.len()..];
    let end = rest
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(rest.len().min(96));
    Some(String::from_utf8_lossy(&rest[..end]).trim().to_string())
}

fn normalize_headers_for_compat(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 64);
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i..].starts_with(b"H Firmware type:") {
            let nl = raw[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|p| i + p + 1)
                .unwrap_or(raw.len());
            out.extend_from_slice(b"H Firmware type:Cleanflight\n");
            i = nl;
        } else if raw[i..].starts_with(b"H Firmware revision:") {
            let nl = raw[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|p| i + p + 1)
                .unwrap_or(raw.len());
            let line = &raw[i..nl];
            let s = String::from_utf8_lossy(line);
            if s.contains("Betaflight")
                && !(s.contains(" 4.2.")
                    || s.contains(" 4.3.")
                    || s.contains(" 4.4.")
                    || s.contains(" 4.5."))
            {
                out.extend_from_slice(b"H Firmware revision:Betaflight 4.5.0 (compat)\n");
            } else {
                out.extend_from_slice(line);
            }
            i = nl;
        } else if raw[i..].starts_with(b"H debug_mode:") {
            let nl = raw[i..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|p| i + p + 1)
                .unwrap_or(raw.len());
            let line = &raw[i..nl];
            let val_s = String::from_utf8_lossy(&line[b"H debug_mode:".len()..])
                .trim()
                .to_string();
            let parsed = val_s.parse::<u32>().unwrap_or(0);
            if parsed > 65 {
                out.extend_from_slice(b"H debug_mode:0\n");
            } else {
                out.extend_from_slice(line);
            }
            i = nl;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

struct Row {
    time_us: u64,
    dt_us: f32,
    gyro: [f32; 3],
    sp: [f32; 3],
    rc: [f32; 4],
    motors: [f32; 4],
}

#[derive(Serialize)]
struct Summary {
    file_name: String,
    sha256: String,
    firmware_revision: String,
    looptime_us: f32,
    frames_total: usize,
    frames_exported: usize,
    duration_s: f32,
    sample_hz: f32,
    dt_median_us: f32,
    dt_p95_us: f32,
    dt_p99_us: f32,
    dt_max_us: f32,
    dt_jitter_w1_us: f32,
    max_gyro_dps: f32,
    clean_end: bool,
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: lockstep-bbl <input.bbl> <out.csv> [--max-frames N]");
        std::process::exit(2);
    }
    let in_path = Path::new(&args[1]);
    let out_path = Path::new(&args[2]);
    let max_frames: usize = args
        .windows(2)
        .find(|w| w[0] == "--max-frames")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(200_000);

    let bytes = fs::read(in_path).expect("read bbl");
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let sha256 = format!("{:x}", hasher.finalize());
    let orig_fw = extract_original_header(&bytes, b"H Firmware revision:")
        .unwrap_or_else(|| "unknown".to_string());
    let looptime_hdr = extract_original_header(&bytes, b"H looptime:")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(125.0);
    let compat = normalize_headers_for_compat(&bytes);

    let file = blackbox_log::File::new(&compat);
    let mut best_rows: Vec<Row> = Vec::new();
    let mut best_clean = false;

    for hdr_res in file.iter() {
        let Ok(headers) = hdr_res else { continue };
        let fmap = FieldMap::from_headers(&headers);
        let (mot_min, mot_max) = parse_motor_bounds(&headers);
        let mot_span = (mot_max - mot_min).max(1.0);
        let mut parser = headers.data_parser();
        let mut rows = Vec::with_capacity(16384);
        let mut prev_raw_t: Option<u64> = None;
        let mut prev_t: Option<u64> = None;
        let mut wrap_off: u64 = 0;
        let mut clean_end = false;

        while let Some(ev) = parser.next() {
            match ev {
                ParserEvent::Event(Event::End { .. }) => clean_end = true,
                ParserEvent::Main(main) => {
                    let raw_t = main.time_raw();
                    if let Some(prev) = prev_raw_t
                        && raw_t + 1_000_000 < prev
                        && prev > (1u64 << 31)
                    {
                        wrap_off = wrap_off.saturating_add(1u64 << 32);
                    }
                    prev_raw_t = Some(raw_t);
                    let time_us = raw_t.saturating_add(wrap_off);
                    let dt_us = prev_t
                        .map(|p| time_us.saturating_sub(p) as f32)
                        .unwrap_or(looptime_hdr);
                    prev_t = Some(time_us);

                    let mut gyro = [0.0f32; 3];
                    for (i, slot) in gyro.iter_mut().enumerate() {
                        if let Some(fi) = fmap.gyro[i]
                            && let Some(v) = main.get(fi)
                        {
                            *slot = val_as_f32(v);
                        }
                    }
                    let mut sp = [0.0f32; 3];
                    for (i, slot) in sp.iter_mut().enumerate() {
                        if let Some(fi) = fmap.setpoint[i]
                            && let Some(v) = main.get(fi)
                        {
                            *slot = match v {
                                MainValue::Rotation(rot) => rot.get::<radian_per_second>() as f32,
                                _ => val_as_f32(v) * DEG_TO_RAD,
                            };
                        } else if let Some(fi) = fmap.rc_cmd[i]
                            && let Some(v) = main.get(fi)
                        {
                            *slot = (val_as_f32(v) / 500.0) * 670.0 * DEG_TO_RAD;
                        }
                    }
                    let mut rc = [0.0f32; 4];
                    for (i, slot) in rc.iter_mut().enumerate() {
                        if let Some(fi) = fmap.rc_cmd[i]
                            && let Some(v) = main.get(fi)
                        {
                            *slot = val_as_f32(v);
                        }
                    }
                    let mut motors = [0.0f32; 4];
                    for (i, slot) in motors.iter_mut().enumerate() {
                        if let Some(fi) = fmap.motor[i]
                            && let Some(v) = main.get(fi)
                        {
                            *slot = ((val_as_f32(v) - mot_min) / mot_span).clamp(0.0, 1.0);
                        }
                    }
                    rows.push(Row {
                        time_us,
                        dt_us,
                        gyro,
                        sp,
                        rc,
                        motors,
                    });
                }
                _ => {}
            }
        }
        if rows.len() > best_rows.len() {
            best_rows = rows;
            best_clean = clean_end;
        }
    }

    let total = best_rows.len();
    let duration_s = if total >= 2 {
        (best_rows[total - 1].time_us.saturating_sub(best_rows[0].time_us)) as f32 * 1e-6
    } else {
        0.0
    };
    let mut dts: Vec<f32> = best_rows
        .iter()
        .skip(1)
        .map(|r| r.dt_us)
        .filter(|x| x.is_finite() && *x > 0.0)
        .collect();
    dts.sort_by(|a, b| a.total_cmp(b));
    let pct = |q: f32| -> f32 {
        if dts.is_empty() {
            return 0.0;
        }
        let idx = ((q * (dts.len() - 1) as f32).round() as usize).min(dts.len() - 1);
        dts[idx]
    };
    let dt_med = pct(0.50);
    let dt_p95 = pct(0.95);
    let dt_p99 = pct(0.99);
    let dt_max = dts.last().copied().unwrap_or(0.0);
    // Wasserstein-1 distance between empirical dt_us distribution and Dirac delta at dt_median_us
    let dt_w1 = if dts.is_empty() {
        0.0
    } else {
        let acc: f64 = dts.iter().map(|&x| ((x - dt_med).abs()) as f64).sum();
        (acc / (dts.len() as f64)) as f32
    };
    let sample_hz = if dt_med > 1.0 { 1_000_000.0 / dt_med } else { 0.0 };
    let max_gyro_dps = best_rows
        .iter()
        .flat_map(|r| r.gyro.iter())
        .map(|g| g.abs() / DEG_TO_RAD)
        .fold(0.0f32, f32::max);

    if let Some(p) = out_path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let f = File::create(out_path).expect("create out csv");
    let mut w = BufWriter::new(f);
    writeln!(w, "time_us,dt_us,gx,gy,gz,spx,spy,spz,rc0,rc1,rc2,rc3,m0,m1,m2,m3").expect("hdr");
    let stride = (total / max_frames).max(1);
    let mut exported = 0usize;
    for r in best_rows.iter().step_by(stride).take(max_frames) {
        writeln!(
            w,
            "{},{:.1},{:.5},{:.5},{:.5},{:.5},{:.5},{:.5},{:.1},{:.1},{:.1},{:.1},{:.4},{:.4},{:.4},{:.4}",
            r.time_us,
            r.dt_us,
            r.gyro[0],
            r.gyro[1],
            r.gyro[2],
            r.sp[0],
            r.sp[1],
            r.sp[2],
            r.rc[0],
            r.rc[1],
            r.rc[2],
            r.rc[3],
            r.motors[0],
            r.motors[1],
            r.motors[2],
            r.motors[3],
        )
        .expect("write row");
        exported += 1;
    }
    w.flush().expect("flush");

    let summary = Summary {
        file_name: in_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string(),
        sha256,
        firmware_revision: orig_fw,
        looptime_us: looptime_hdr,
        frames_total: total,
        frames_exported: exported,
        duration_s,
        sample_hz,
        dt_median_us: dt_med,
        dt_p95_us: dt_p95,
        dt_p99_us: dt_p99,
        dt_max_us: dt_max,
        dt_jitter_w1_us: dt_w1,
        max_gyro_dps,
        clean_end: best_clean,
    };
    println!("{}", serde_json::to_string(&summary).expect("json"));
}
