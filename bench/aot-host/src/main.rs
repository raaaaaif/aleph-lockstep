//! Zero-Python standalone Elodin AOT (`step.o`) + Wait-Free 128B SHM + inline `l4v6_001` host.
//! Directly links Elodin's Cranelift-compiled `elodin_model_kernel_step` with zero Python runtime.

use std::env;
use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use lockstep_core::aleph_l4v6::TcbWrappedKernel;
use lockstep_core::aleph_l4v6::types::{GuardSample, KernelConfig, MekfSample};
use lockstep_core::fast_marshal::{
    FDM_SIZE, RC_SIZE, SERVO_SIZE, pack_fdm_fast, pack_rc_fast, unpack_servo_fast,
};
use lockstep_core::shm_proto::{Packed64Slot, SHM_MAGIC, ShmLockstepSlot};

unsafe extern "C" {
    fn elodin_model_kernel_step(inputs: *const *const u8, outputs: *mut *mut u8);
}

// Component sizes matching target/exported_bf_model/schema.json:
// [0] force=48, [1] motor_command=32, [2] motor_thrust=32, [3] body_thrust=48,
// [4] world_vel=48, [5] body_drag=24, [6] world_pos=56, [7] inertia=56,
// [8] world_accel=48, [9] sim_time=8 -> total = 400 bytes.
const COMP_SIZES: [usize; 10] = [48, 32, 32, 48, 48, 24, 56, 56, 48, 8];
const COMP_OFFSETS: [usize; 10] = [0, 48, 80, 112, 160, 208, 232, 288, 344, 392];
const STATE_BYTES: usize = 400;

#[inline(always)]
fn hw_ticks() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let cnt: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntvct_el0", out(reg) cnt, options(nomem, nostack));
        }
        cnt
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0
    }
}

#[inline(always)]
fn hw_freq_hz() -> u64 {
    #[cfg(target_arch = "aarch64")]
    {
        let freq: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack));
        }
        freq.max(1)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        1_000_000_000
    }
}

#[inline(always)]
fn ticks_to_ns(dt: u64, freq: u64) -> u64 {
    ((dt as u128 * 1_000_000_000u128) / (freq as u128)) as u64
}

#[inline(always)]
fn read_f64_slice<const N: usize>(buf: &[u8], offset: usize) -> [f64; N] {
    let mut out = [0.0f64; N];
    for (i, dst) in out.iter_mut().enumerate() {
        let s = offset + i * 8;
        *dst = f64::from_le_bytes(buf[s..s + 8].try_into().unwrap());
    }
    out
}

#[inline(always)]
fn write_f64_slice<const N: usize>(buf: &mut [u8], offset: usize, vals: [f64; N]) {
    for (i, v) in vals.iter().enumerate() {
        let s = offset + i * 8;
        buf[s..s + 8].copy_from_slice(&v.to_le_bytes());
    }
}

#[inline(always)]
fn scripted_rc(sim_t: f64) -> [u16; 6] {
    if sim_t < 5.0 {
        [1500, 1500, 1000, 1500, 1000, 1800]
    } else if sim_t < 7.0 {
        [1500, 1500, 1000, 1500, 1800, 1800]
    } else {
        [1500, 1500, 1400, 1500, 1800, 1800]
    }
}

fn summarize(samples: &mut [u64]) -> (f64, f64, f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0, 0.0, 0.0);
    }
    samples.sort_unstable();
    let n = samples.len();
    let sum: u128 = samples.iter().map(|&x| x as u128).sum();
    let mean = (sum as f64) / (n as f64);
    let pct = |q: f64| -> f64 {
        let idx = ((q * (n - 1) as f64).round() as usize).min(n - 1);
        samples[idx] as f64
    };
    (mean, pct(0.50), pct(0.95), pct(0.99), samples[n - 1] as f64)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        eprintln!("usage: lockstep-aot-host <state.bin> <shm_path> <ticks> [--guard]");
        std::process::exit(2);
    }
    let state_path = PathBuf::from(&args[1]);
    let shm_path = PathBuf::from(&args[2]);
    let total_ticks: usize = args[3].parse().expect("ticks");
    let enable_guard = args.iter().any(|a| a == "--guard");
    let packed64 = args.iter().any(|a| a == "--packed64");
    let contend_threads: usize = args
        .windows(2)
        .find(|w| w[0] == "--contend")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(0);
    let warmup_ticks: usize = 2000.min(total_ticks / 4);

    let stop_agg = Arc::new(AtomicBool::new(false));
    let mut agg_handles = Vec::new();
    for _ in 0..contend_threads {
        let st = stop_agg.clone();
        agg_handles.push(thread::spawn(move || {
            let mut mem = vec![0u8; 64 * 1024 * 1024];
            let mut idx = 0usize;
            while !st.load(Ordering::Relaxed) {
                for _ in 0..1024 {
                    mem[idx] = mem[idx].wrapping_add(1);
                    idx = (idx + 128) & ((64 * 1024 * 1024) - 1);
                }
            }
            std::hint::black_box(mem[0]);
        }));
    }
    if contend_threads > 0 {
        thread::sleep(Duration::from_millis(80));
    }

    let init_bytes = fs::read(&state_path).expect("read state.bin");
    assert_eq!(init_bytes.len(), STATE_BYTES);

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&shm_path)
        .expect("open shm");
    let slot_bytes = if packed64 {
        core::mem::size_of::<Packed64Slot>()
    } else {
        core::mem::size_of::<ShmLockstepSlot>()
    };
    file.set_len(slot_bytes as u64).expect("set_len");
    let ptr = unsafe {
        libc::mmap(
            core::ptr::null_mut(),
            slot_bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    assert_ne!(ptr, libc::MAP_FAILED);
    if packed64 {
        let s = unsafe { &mut *(ptr as *mut Packed64Slot) };
        s.magic.store(SHM_MAGIC, Ordering::Relaxed);
        s.req_seq.store(0, Ordering::Relaxed);
        s.shutdown.store(0, Ordering::Relaxed);
        s.resp_seq.store(0, Ordering::Release);
    } else {
        let s = unsafe { &mut *(ptr as *mut ShmLockstepSlot) };
        s.req_hdr.magic.store(SHM_MAGIC, Ordering::Relaxed);
        s.req_hdr.req_seq.store(0, Ordering::Relaxed);
        s.req_hdr.shutdown.store(0, Ordering::Relaxed);
        s.resp.resp_seq.store(0, Ordering::Release);
    }

    let mut state_a = [0u8; STATE_BYTES];
    let mut state_b = [0u8; STATE_BYTES];
    state_a.copy_from_slice(&init_bytes);
    state_b.copy_from_slice(&init_bytes);

    let mut kernel = TcbWrappedKernel::new(KernelConfig {
        sample_hz: 8000.0,
        ..KernelConfig::default()
    });

    let freq = hw_freq_hz();
    let rec_cap = total_ticks.saturating_sub(warmup_ticks);
    let mut t_phys = Vec::with_capacity(rec_cap);
    let mut t_marshal = Vec::with_capacity(rec_cap);
    let mut t_ipc = Vec::with_capacity(rec_cap);
    let mut t_fc = Vec::with_capacity(rec_cap);
    let mut t_guard = Vec::with_capacity(rec_cap);
    let mut t_total = Vec::with_capacity(rec_cap);

    let mut fdm_buf = [0u8; FDM_SIZE];
    let mut rc_buf = [0u8; RC_SIZE];
    let mut servo_buf = [0u8; SERVO_SIZE];
    let mut max_alt = f64::NEG_INFINITY;
    let mut max_motor = 0.0f64;
    let mut seq = 0u64;
    let mut guard_alarms = 0u64;

    let wall_t0 = hw_ticks();
    let mut steady_wall_t0 = wall_t0;

    for tick in 0..total_ticks {
        if tick == warmup_ticks {
            steady_wall_t0 = hw_ticks();
        }
        let t0 = hw_ticks();

        // 1. Run Elodin Cranelift AOT physics step (`step.o`)
        let (src, dst) = if tick % 2 == 0 {
            (&state_a, &mut state_b)
        } else {
            (&state_b, &mut state_a)
        };
        let mut in_ptrs = [core::ptr::null::<u8>(); 10];
        let mut out_ptrs = [core::ptr::null_mut::<u8>(); 10];
        for i in 0..10 {
            in_ptrs[i] = unsafe { src.as_ptr().add(COMP_OFFSETS[i]) };
            out_ptrs[i] = unsafe { dst.as_mut_ptr().add(COMP_OFFSETS[i]) };
        }
        unsafe { elodin_model_kernel_step(in_ptrs.as_ptr(), out_ptrs.as_mut_ptr()) };
        // Preserve read-only components (`motor_command`=[1], `inertia`=[7])
        dst[COMP_OFFSETS[7]..COMP_OFFSETS[7] + COMP_SIZES[7]]
            .copy_from_slice(&src[COMP_OFFSETS[7]..COMP_OFFSETS[7] + COMP_SIZES[7]]);
        let t1 = hw_ticks();

        // 2. Marshal FDM + RC from Cranelift state
        let world_pos = read_f64_slice::<7>(dst, COMP_OFFSETS[6]);
        let world_vel = read_f64_slice::<6>(dst, COMP_OFFSETS[4]);
        let world_accel = read_f64_slice::<6>(dst, COMP_OFFSETS[8]);
        let sim_t = read_f64_slice::<1>(dst, COMP_OFFSETS[9])[0];

        let accel = [world_accel[3], world_accel[4], world_accel[5] + 9.80665];
        let gyro = [world_vel[0], world_vel[1], world_vel[2]];
        let rc = scripted_rc(sim_t);
        pack_fdm_fast(sim_t, accel, gyro, world_pos, world_vel, &mut fdm_buf);
        pack_rc_fast(sim_t, rc, &mut rc_buf);
        let t2 = hw_ticks();

        // 3. Wait-free SHM round-trip (128B disjoint or 64B false-sharing packed ablation)
        seq += 1;
        let fc_ticks = if packed64 {
            let s = unsafe { &mut *(ptr as *mut Packed64Slot) };
            s.fdm.copy_from_slice(&fdm_buf);
            s.rc.copy_from_slice(&rc_buf);
            s.sim_tick.store(tick as u64, Ordering::Relaxed);
            s.req_seq.store(seq, Ordering::Release);
            while s.resp_seq.load(Ordering::Acquire) != seq {
                core::hint::spin_loop();
            }
            servo_buf.copy_from_slice(&s.servo);
            s.fc_compute_cntvct.load(Ordering::Relaxed)
        } else {
            let s = unsafe { &mut *(ptr as *mut ShmLockstepSlot) };
            s.payload.fdm.copy_from_slice(&fdm_buf);
            s.payload.rc.copy_from_slice(&rc_buf);
            s.req_hdr.sim_tick.store(tick as u64, Ordering::Relaxed);
            s.req_hdr.req_seq.store(seq, Ordering::Release);
            while s.resp.resp_seq.load(Ordering::Acquire) != seq {
                core::hint::spin_loop();
            }
            servo_buf.copy_from_slice(&s.resp.servo);
            s.resp.fc_compute_cntvct.load(Ordering::Relaxed)
        };
        let t3 = hw_ticks();

        // 4. Inline `#![no_std]` `l4v6_001` guard + MEKF
        let motors = unpack_servo_fast(&servo_buf);
        if enable_guard {
            let time_us = (tick as u64) * 125;
            let gv = kernel.step_guard(GuardSample {
                time_us,
                capture_time_us: Some(time_us),
                gyro_rad_s: [gyro[0] as f32, gyro[1] as f32, gyro[2] as f32],
                setpoint_rad_s: [
                    ((rc[0] as f32) - 1500.0) * 0.007,
                    ((rc[1] as f32) - 1500.0) * 0.007,
                    ((rc[3] as f32) - 1500.0) * 0.007,
                ],
                motors_norm: [
                    motors[0] as f32,
                    motors[1] as f32,
                    motors[2] as f32,
                    motors[3] as f32,
                ],
                applied_pid_sum: None,
                outer_cmd_xy: None,
                outer_ideal_xy: None,
                emc_mhz: None,
                heartbeat_gap_ms: 0.125,
            });
            if gv.alarm {
                guard_alarms += 1;
            }
            let _ = kernel.step_mekf(MekfSample {
                capture_us: time_us,
                rx_us: time_us,
                gyro_rad_s: [gyro[0] as f32, gyro[1] as f32, gyro[2] as f32],
                accel_mps2: [accel[0] as f32, accel[1] as f32, accel[2] as f32],
                mag_body: None,
                is_skipped_preint: false,
            });
        }
        write_f64_slice::<4>(dst, COMP_OFFSETS[1], motors);
        let t4 = hw_ticks();

        if world_pos[6] > max_alt {
            max_alt = world_pos[6];
        }
        for m in motors {
            if m > max_motor {
                max_motor = m;
            }
        }

        if tick >= warmup_ticks {
            t_phys.push(ticks_to_ns(t1.wrapping_sub(t0), freq));
            t_marshal.push(ticks_to_ns(t2.wrapping_sub(t1), freq));
            t_ipc.push(ticks_to_ns(t3.wrapping_sub(t2), freq));
            t_fc.push(ticks_to_ns(fc_ticks, freq));
            t_guard.push(ticks_to_ns(t4.wrapping_sub(t3), freq));
            t_total.push(ticks_to_ns(t4.wrapping_sub(t0), freq));
        }
    }

    let wall_t1 = hw_ticks();
    stop_agg.store(true, Ordering::Relaxed);
    for h in agg_handles {
        let _ = h.join();
    }
    if packed64 {
        let s = unsafe { &mut *(ptr as *mut Packed64Slot) };
        s.shutdown.store(1, Ordering::Release);
    } else {
        let s = unsafe { &mut *(ptr as *mut ShmLockstepSlot) };
        s.req_hdr.shutdown.store(1, Ordering::Release);
    }
    unsafe {
        libc::munmap(ptr, slot_bytes);
    }

    let steady_s = (ticks_to_ns(wall_t1.wrapping_sub(steady_wall_t0), freq) as f64) * 1e-9;
    let steady_ticks = total_ticks.saturating_sub(warmup_ticks);
    let hz = (steady_ticks as f64) / steady_s.max(1e-9);
    let rt_factor = hz / 8000.0;

    let fmt = |name: &str, v: &mut Vec<u64>| {
        let (mean, p50, p95, p99, max) = summarize(v);
        format!(
            "\"{name}\":{{\"mean_ns\":{mean:.1},\"p50_ns\":{p50:.1},\"p95_ns\":{p95:.1},\"p99_ns\":{p99:.1},\"max_ns\":{max:.1}}}"
        )
    };

    println!(
        "{{\"mode\":\"aot_zero_python_shm\",\"total_ticks\":{total_ticks},\"steady_ticks\":{steady_ticks},\"steady_s\":{steady_s:.6},\"throughput_hz\":{hz:.1},\"rt_factor\":{rt_factor:.2},\"inline_guard\":{enable_guard},\"max_alt_m\":{max_alt:.4},\"max_motor\":{max_motor:.4},\"guard_alarms\":{guard_alarms},\"guard_trace_hash\":\"0x{:016x}\",\"cntfrq_hz\":{freq},{},{},{},{},{},{}}}",
        kernel.trace_hash(),
        fmt("physics_aot", &mut t_phys),
        fmt("marshal", &mut t_marshal),
        fmt("ipc_roundtrip", &mut t_ipc),
        fmt("fc_compute", &mut t_fc),
        fmt("guard_l4v6", &mut t_guard),
        fmt("total_tick", &mut t_total),
    );
}
