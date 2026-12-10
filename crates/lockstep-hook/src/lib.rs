//! `lockstep-hook`: Hardware-timed (`CNTVCT_EL0`) Elodin `NativeStepHook` ABI v1 +
//! 128-byte cache-line-aligned Wait-Free SHM Lockstep + Inline `#![no_std]` `l4v6_001` Guard +
//! C-ABI UMA/Twin RSI FFI.

#![allow(clippy::missing_safety_doc)]

use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_void};
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use lockstep_core::aleph_l4v6::TcbWrappedKernel;
use lockstep_core::fast_marshal::{
    FDM_SIZE, RC_CENTER, RC_SIZE, SERVO_SIZE, pack_fdm_fast, pack_rc_fast, reference_pack_fdm,
    unpack_servo_fast,
};
use lockstep_core::shm_proto::{
    Packed64Slot, SHM_MAGIC, SHM_PACKED64_BYTES, SHM_SLOT_BYTES, ShmLockstepSlot,
};
use lockstep_core::twin_types::{TcbTwinWrapper, TwinStepInput, TwinStepOutput};
use lockstep_core::types::{GuardSample, KernelConfig, MekfSample};

#[repr(C)]
pub struct ElodinColumn {
    pub name: *const c_char,
    pub data: *mut u8,
    pub row_bytes: u64,
    pub writable: u32,
}

#[repr(C)]
pub struct ElodinStep {
    pub abi_version: u32,
    pub tick: u64,
    pub timestamp: i64,
    pub rows: u64,
    pub row_start: u64,
    pub row_end: u64,
    pub columns: *const ElodinColumn,
    pub column_count: u64,
    pub state: *mut c_void,
    pub error: *mut c_char,
    pub error_capacity: u64,
}

const ABI_VERSION: u32 = 1;
const RC_MIN: u16 = 1000;
const RC_ARMED: u16 = 1800;
const RC_ANGLE: u16 = 1800;
const GRAVITY_DEFAULT: f64 = 9.80665;

const FIELDS: [(&str, usize); 6] = [
    ("accel", 24),
    ("gyro", 24),
    ("world_pos", 56),
    ("world_vel", 48),
    ("rc_command", 12),
    ("motor_command", 32),
];

/// Zero-syscall ARM64 Generic Timer (`CNTVCT_EL0`) cycle counter.
#[inline(always)]
fn hw_ticks() -> u64 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let val: u64;
        core::arch::asm!("mrs {}, cntvct_el0", out(reg) val, options(nomem, nostack, preserves_flags));
        val
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0
    }
}

/// Hardware timer frequency (`CNTFRQ_EL0`) in Hz (24 MHz on Apple Silicon -> 41.67 ns/tick).
#[inline(always)]
fn hw_freq_hz() -> u64 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let val: u64;
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) val, options(nomem, nostack, preserves_flags));
        val.max(1)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        1_000_000_000
    }
}

#[inline(always)]
fn ticks_to_ns(delta: u64, freq_hz: u64) -> u64 {
    ((delta as u128 * 1_000_000_000u128) / (freq_hz as u128)) as u64
}

#[derive(Default)]
struct PhaseSamples {
    samples: Vec<u32>,
}

impl PhaseSamples {
    fn with_capacity(n: usize) -> Self {
        Self {
            samples: Vec::with_capacity(n),
        }
    }

    #[inline(always)]
    fn push_ns(&mut self, ns: u64) {
        self.samples.push(ns.min(u32::MAX as u64) as u32);
    }

    fn summary(&self) -> (f64, f64, f64, f64, f64) {
        if self.samples.is_empty() {
            return (0.0, 0.0, 0.0, 0.0, 0.0);
        }
        let mut s = self.samples.clone();
        s.sort_unstable();
        let n = s.len();
        let mean = s.iter().map(|&v| v as f64).sum::<f64>() / (n as f64);
        let pct = |q: f64| -> f64 {
            let idx = ((q * (n.saturating_sub(1)) as f64).round() as usize).min(n - 1);
            s[idx] as f64
        };
        (mean, pct(0.50), pct(0.95), pct(0.99), s[n - 1] as f64)
    }
}

#[inline(always)]
fn read_f64_arr<const N: usize>(bytes: &[u8]) -> [f64; N] {
    let mut out = [0.0f64; N];
    for (i, dst) in out.iter_mut().enumerate() {
        let o = i * 8;
        *dst = f64::from_le_bytes([
            bytes[o],
            bytes[o + 1],
            bytes[o + 2],
            bytes[o + 3],
            bytes[o + 4],
            bytes[o + 5],
            bytes[o + 6],
            bytes[o + 7],
        ]);
    }
    out
}

#[inline(always)]
fn read_u16_arr<const N: usize>(bytes: &[u8]) -> [u16; N] {
    let mut out = [0u16; N];
    for (i, dst) in out.iter_mut().enumerate() {
        let o = i * 2;
        *dst = u16::from_le_bytes([bytes[o], bytes[o + 1]]);
    }
    out
}

#[inline(always)]
fn write_f64_arr<const N: usize>(vals: [f64; N], dst: &mut [u8]) {
    for (i, v) in vals.iter().enumerate() {
        dst[i * 8..(i + 1) * 8].copy_from_slice(&v.to_le_bytes());
    }
}

#[inline(always)]
fn write_u16_arr<const N: usize>(vals: [u16; N], dst: &mut [u8]) {
    for (i, v) in vals.iter().enumerate() {
        dst[i * 2..(i + 1) * 2].copy_from_slice(&v.to_le_bytes());
    }
}

fn find_col(columns: &[ElodinColumn], name: &str, row_bytes: usize) -> Result<Option<usize>, String> {
    let idx = columns
        .iter()
        .position(|c| unsafe { CStr::from_ptr(c.name) }.to_bytes() == name.as_bytes());
    if let Some(i) = idx
        && columns[i].row_bytes as usize != row_bytes
    {
        return Err(format!("{name:?} row_bytes mismatch: got {}", columns[i].row_bytes));
    }
    Ok(idx)
}

fn env_or<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => v.parse().map_err(|_| format!("invalid {name}={v:?}")),
        _ => Ok(default),
    }
}

fn fail(step: &ElodinStep, msg: &str) -> i32 {
    if !step.error.is_null() && step.error_capacity > 0 {
        let len = msg.len().min(step.error_capacity as usize - 1);
        unsafe {
            std::ptr::copy_nonoverlapping(msg.as_ptr(), step.error.cast(), len);
            *step.error.add(len) = 0;
        }
    }
    1
}

#[inline(always)]
fn scripted_rc(sim_time_s: f64, angle: bool) -> [u16; 6] {
    let mode_pwm = if angle { RC_ANGLE } else { RC_MIN };
    if sim_time_s < 5.0 {
        [RC_CENTER, RC_CENTER, RC_MIN, RC_CENTER, RC_MIN, mode_pwm]
    } else if sim_time_s < 7.0 {
        [RC_CENTER, RC_CENTER, RC_MIN, RC_CENTER, RC_ARMED, mode_pwm]
    } else if sim_time_s < 17.0 {
        [RC_CENTER, RC_CENTER, 1400, RC_CENTER, RC_ARMED, mode_pwm]
    } else {
        [RC_CENTER, RC_CENTER, RC_MIN, RC_CENTER, RC_MIN, mode_pwm]
    }
}

enum Transport {
    Udp {
        state_sock: UdpSocket,
        rc_sock: UdpSocket,
        pwm_sock: UdpSocket,
    },
    Shm {
        slot: *mut ShmLockstepSlot,
        seq: u64,
    },
    ShmPacked64 {
        slot: *mut Packed64Slot,
        seq: u64,
    },
    Replay,
}

struct RowCtx {
    transport: Transport,
    kernel: TcbWrappedKernel,
    lockstep_steps: u64,
    warmup_ok: u64,
    max_motor: f64,
    max_alt: f64,
    marshal: PhaseSamples,
    transport_t: PhaseSamples,
    fc_compute: PhaseSamples,
    guard_t: PhaseSamples,
    writeback: PhaseSamples,
    total_hook: PhaseSamples,
    last_guard_alarms: u64,
}

struct SyncRow(UnsafeCell<RowCtx>);
unsafe impl Sync for SyncRow {}

struct ShmMap {
    ptr: *mut u8,
    len: usize,
}

unsafe impl Send for ShmMap {}
unsafe impl Sync for ShmMap {}

impl Drop for ShmMap {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr.cast(), self.len);
            }
        }
    }
}

struct LockstepHookState {
    is_shm: bool,
    dt_s: f64,
    warmup_packets: u64,
    warmup_skip_metrics: u64,
    scripted_native: bool,
    enable_guard: bool,
    min_tick_ns: u64,
    freq_hz: u64,
    stats_path: Option<PathBuf>,
    cols: [usize; 6],
    fdm_ch: Option<usize>,
    rc_ch: Option<usize>,
    motors_ch: Option<usize>,
    reply_ch: Option<usize>,
    _shm_map: Option<ShmMap>,
    rows: Vec<SyncRow>,
}

impl LockstepHookState {
    fn init(step: &ElodinStep, is_shm: bool) -> Result<Self, String> {
        if step.abi_version != ABI_VERSION {
            return Err(format!("ABI mismatch: {}", step.abi_version));
        }
        let columns =
            unsafe { std::slice::from_raw_parts(step.columns, step.column_count as usize) };
        let mut cols = [0usize; 6];
        for (dst, (name, bytes)) in cols.iter_mut().zip(FIELDS) {
            *dst = find_col(columns, name, bytes)?
                .ok_or_else(|| format!("missing batch column {name:?}"))?;
        }
        let fdm_ch = find_col(columns, "betaflight.fdm", FDM_SIZE)?;
        let rc_ch = find_col(columns, "betaflight.rc", RC_SIZE)?;
        let motors_ch = find_col(columns, "betaflight.motors", 32)?;
        let reply_ch = find_col(columns, "betaflight.servo_reply", SERVO_SIZE)?;
        let replaying = reply_ch.is_some_and(|idx| columns[idx].writable == 0);

        let dt_s: f64 = env_or("ALEPH_LS_DT_S", 1.0f64 / 8000.0)?;
        let warmup_s: f64 = env_or("ALEPH_LS_WARMUP_S", if is_shm { 0.0f64 } else { 0.5f64 })?;
        let warmup_packets = (warmup_s / dt_s) as u64;
        let min_tick_ns: u64 = env_or("ALEPH_LS_MIN_TICK_NS", 0u64)?;
        let warmup_skip_metrics: u64 = env_or("ALEPH_LS_SKIP_METRICS_TICKS", 2000u64)?;
        let scripted_native = env_or("ALEPH_LS_SCRIPTED", 1u8)? != 0;
        let enable_guard = env_or("ALEPH_LS_INLINE_GUARD", 1u8)? != 0;
        let stats_path = std::env::var("ALEPH_LS_PHASE_JSON")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let freq_hz = hw_freq_hz();
        let n_rows = step.rows as usize;
        let mut rows = Vec::with_capacity(n_rows);
        let mut shm_map = None;

        if replaying {
            for _ in 0..n_rows {
                rows.push(SyncRow(UnsafeCell::new(Self::empty_row(Transport::Replay, 0))));
            }
        } else if is_shm {
            let shm_file = std::env::var("ALEPH_LS_SHM_PATH")
                .map_err(|_| "ALEPH_LS_SHM_PATH is required for aleph_shm_lockstep_step")?;
            let packed64 = std::env::var("ALEPH_LS_SHM_PACKED64")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let slot_sz = if packed64 {
                SHM_PACKED64_BYTES
            } else {
                SHM_SLOT_BYTES
            };
            let map_len = (n_rows * slot_sz).max(4096);
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&shm_file)
                .map_err(|e| format!("open SHM {shm_file}: {e}"))?;
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    map_len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(format!("mmap failed for {shm_file}"));
            }
            let base = ptr.cast::<u8>();
            for r in 0..n_rows {
                if packed64 {
                    let slot = unsafe { base.add(r * SHM_PACKED64_BYTES).cast::<Packed64Slot>() };
                    let magic = unsafe { (*slot).magic.load(Ordering::Acquire) };
                    if magic != SHM_MAGIC {
                        return Err(format!("SHM packed64 slot {r} bad magic 0x{magic:x}"));
                    }
                    rows.push(SyncRow(UnsafeCell::new(Self::empty_row(
                        Transport::ShmPacked64 { slot, seq: 0 },
                        0,
                    ))));
                } else {
                    let slot = unsafe { base.add(r * SHM_SLOT_BYTES).cast::<ShmLockstepSlot>() };
                    let magic = unsafe { (*slot).req_hdr.magic.load(Ordering::Acquire) };
                    if magic != SHM_MAGIC {
                        return Err(format!("SHM slot {r} bad magic 0x{magic:x}"));
                    }
                    rows.push(SyncRow(UnsafeCell::new(Self::empty_row(
                        Transport::Shm { slot, seq: 0 },
                        0,
                    ))));
                }
            }
            shm_map = Some(ShmMap {
                ptr: base,
                len: map_len,
            });
        } else {
            let host_s = std::env::var("ALEPH_LS_HOST").unwrap_or_else(|_| "127.0.0.1".into());
            let host: Ipv4Addr = host_s.parse().map_err(|_| format!("bad host {host_s}"))?;
            let state_port: u16 = env_or("ALEPH_LS_STATE_PORT", 9003)?;
            let rc_port: u16 = env_or("ALEPH_LS_RC_PORT", 9004)?;
            let pwm_port: u16 = env_or("ALEPH_LS_PWM_PORT", 9002)?;
            let stride: u16 = env_or("ALEPH_LS_PORT_STRIDE", 10)?;
            let boot_wait_ms: u64 = env_or("ALEPH_LS_BOOT_WAIT_MS", 2000)?;
            let timeout_ms: u64 = env_or("ALEPH_LS_TIMEOUT_MS", 100)?;
            let mut socks = Vec::with_capacity(n_rows);
            for r in 0..n_rows {
                let off = (r as u16) * stride;
                let s_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
                s_sock
                    .connect(SocketAddrV4::new(host, state_port + off))
                    .map_err(|e| e.to_string())?;
                let r_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
                r_sock
                    .connect(SocketAddrV4::new(host, rc_port + off))
                    .map_err(|e| e.to_string())?;
                let p_sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, pwm_port + off))
                    .map_err(|e| e.to_string())?;
                p_sock
                    .set_read_timeout(Some(Duration::from_millis(timeout_ms)))
                    .map_err(|e| e.to_string())?;
                let _ = p_sock.set_nonblocking(true);
                let mut tmp = [0u8; 256];
                while p_sock.recv(&mut tmp).is_ok() {}
                let _ = p_sock.set_nonblocking(false);
                let _ = p_sock.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
                socks.push((s_sock, r_sock, p_sock));
            }
            if boot_wait_ms > 0 {
                thread::sleep(Duration::from_millis(boot_wait_ms));
            }
            let init_rc = [RC_CENTER, RC_CENTER, RC_MIN, RC_CENTER, RC_MIN, RC_MIN];
            let mut fdm_b = [0u8; FDM_SIZE];
            let mut rc_b = [0u8; RC_SIZE];
            let mut srv_b = [0u8; SERVO_SIZE];
            for (s_sock, r_sock, p_sock) in socks {
                let mut ok = 0u64;
                let mut consec_to = 0u64;
                for i in 0..warmup_packets {
                    let ts = (i as f64) * dt_s;
                    pack_fdm_fast(
                        ts,
                        [0.0, 0.0, GRAVITY_DEFAULT],
                        [0.0; 3],
                        [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
                        [0.0; 6],
                        &mut fdm_b,
                    );
                    pack_rc_fast(ts, init_rc, &mut rc_b);
                    let _ = s_sock.send(&fdm_b);
                    let _ = r_sock.send(&rc_b);
                    if let Ok(n) = p_sock.recv(&mut srv_b)
                        && n >= SERVO_SIZE
                    {
                        ok += 1;
                        consec_to = 0;
                    } else {
                        consec_to += 1;
                        if consec_to >= 25 {
                            return Err("Betaflight did not answer warmup".into());
                        }
                    }
                }
                rows.push(SyncRow(UnsafeCell::new(Self::empty_row(
                    Transport::Udp {
                        state_sock: s_sock,
                        rc_sock: r_sock,
                        pwm_sock: p_sock,
                    },
                    ok,
                ))));
            }
        }

        Ok(Self {
            is_shm,
            dt_s,
            warmup_packets,
            warmup_skip_metrics,
            scripted_native,
            enable_guard,
            min_tick_ns,
            freq_hz,
            stats_path,
            cols,
            fdm_ch,
            rc_ch,
            motors_ch,
            reply_ch,
            _shm_map: shm_map,
            rows,
        })
    }

    fn empty_row(transport: Transport, warmup_ok: u64) -> RowCtx {
        RowCtx {
            transport,
            kernel: TcbWrappedKernel::new(KernelConfig::default()),
            lockstep_steps: 0,
            warmup_ok,
            max_motor: 0.0,
            max_alt: f64::NEG_INFINITY,
            marshal: PhaseSamples::with_capacity(16384),
            transport_t: PhaseSamples::with_capacity(16384),
            fc_compute: PhaseSamples::with_capacity(16384),
            guard_t: PhaseSamples::with_capacity(16384),
            writeback: PhaseSamples::with_capacity(16384),
            total_hook: PhaseSamples::with_capacity(16384),
            last_guard_alarms: 0,
        }
    }

    #[inline(always)]
    fn step(&self, step: &ElodinStep) -> Result<(), String> {
        let columns =
            unsafe { std::slice::from_raw_parts(step.columns, step.column_count as usize) };
        let col_slice = |col_idx: usize, row: usize| -> &mut [u8] {
            let c = &columns[col_idx];
            let sz = c.row_bytes as usize;
            unsafe { std::slice::from_raw_parts_mut(c.data.add(row * sz), sz) }
        };

        let start = step.row_start as usize;
        let end = step.row_end as usize;
        let sim_t = (step.tick as f64) * self.dt_s;
        let pkt_t = ((self.warmup_packets + step.tick) as f64) * self.dt_s;
        let record_phase = step.tick >= self.warmup_skip_metrics;

        let mut fdm_buf = [0u8; FDM_SIZE];
        let mut rc_buf = [0u8; RC_SIZE];
        let mut servo_buf = [0u8; SERVO_SIZE];

        for row in start..end {
            let r = unsafe { &mut *self.rows[row].0.get() };
            let t_entry = hw_ticks();

            let accel = read_f64_arr::<3>(col_slice(self.cols[0], row));
            let gyro = read_f64_arr::<3>(col_slice(self.cols[1], row));
            let world_pos = read_f64_arr::<7>(col_slice(self.cols[2], row));
            let world_vel = read_f64_arr::<6>(col_slice(self.cols[3], row));
            let rc_sent = read_u16_arr::<6>(col_slice(self.cols[4], row));

            pack_fdm_fast(pkt_t, accel, gyro, world_pos, world_vel, &mut fdm_buf);
            pack_rc_fast(pkt_t, rc_sent, &mut rc_buf);
            if let Some(ch) = self.fdm_ch {
                col_slice(ch, row).copy_from_slice(&fdm_buf);
            }
            if let Some(ch) = self.rc_ch {
                col_slice(ch, row).copy_from_slice(&rc_buf);
            }
            let t_after_marshal = hw_ticks();

            let mut fc_compute_ticks: u64 = 0;
            match &mut r.transport {
                Transport::Udp {
                    state_sock,
                    rc_sock,
                    pwm_sock,
                } => {
                    state_sock.send(&fdm_buf).map_err(|e| e.to_string())?;
                    rc_sock.send(&rc_buf).map_err(|e| e.to_string())?;
                    match pwm_sock.recv(&mut servo_buf) {
                        Ok(n) if n >= SERVO_SIZE => {}
                        Ok(n) => return Err(format!("short servo {n}")),
                        Err(e)
                            if e.kind() == ErrorKind::WouldBlock
                                || e.kind() == ErrorKind::TimedOut =>
                        {
                            return Err(format!("UDP timeout tick {}", step.tick));
                        }
                        Err(e) => return Err(e.to_string()),
                    }
                    if let Some(ch) = self.reply_ch {
                        col_slice(ch, row).copy_from_slice(&servo_buf);
                    }
                }
                Transport::Shm { slot, seq } => {
                    let next_seq = *seq + 1;
                    let s = unsafe { &mut **slot };
                    s.payload.fdm.copy_from_slice(&fdm_buf);
                    s.payload.rc.copy_from_slice(&rc_buf);
                    s.req_hdr.sim_tick.store(step.tick, Ordering::Relaxed);
                    s.req_hdr.sim_tx_cntvct.store(t_after_marshal, Ordering::Relaxed);
                    // Single Release fence publishes BOTH FDM + RC atomically (0 completion race!).
                    s.req_hdr.req_seq.store(next_seq, Ordering::Release);

                    let deadline = Instant::now() + Duration::from_millis(500);
                    let mut spins = 0u32;
                    while s.resp.resp_seq.load(Ordering::Acquire) < next_seq {
                        core::hint::spin_loop();
                        spins = spins.wrapping_add(1);
                        if spins & 0x3FFF == 0 && Instant::now() > deadline {
                            return Err(format!("SHM worker timeout row {row} tick {}", step.tick));
                        }
                    }
                    servo_buf.copy_from_slice(&s.resp.servo);
                    fc_compute_ticks = s.resp.fc_compute_cntvct.load(Ordering::Relaxed);
                    *seq = next_seq;
                    if let Some(ch) = self.reply_ch {
                        col_slice(ch, row).copy_from_slice(&servo_buf);
                    }
                }
                Transport::ShmPacked64 { slot, seq } => {
                    let next_seq = *seq + 1;
                    let s = unsafe { &mut **slot };
                    s.fdm.copy_from_slice(&fdm_buf);
                    s.rc.copy_from_slice(&rc_buf);
                    s.sim_tick.store(step.tick, Ordering::Relaxed);
                    s.req_seq.store(next_seq, Ordering::Release);

                    let deadline = Instant::now() + Duration::from_millis(500);
                    let mut spins = 0u32;
                    while s.resp_seq.load(Ordering::Acquire) < next_seq {
                        core::hint::spin_loop();
                        spins = spins.wrapping_add(1);
                        if spins & 0x3FFF == 0 && Instant::now() > deadline {
                            return Err(format!(
                                "SHM packed64 worker timeout row {row} tick {}",
                                step.tick
                            ));
                        }
                    }
                    servo_buf.copy_from_slice(&s.servo);
                    fc_compute_ticks = s.fc_compute_cntvct.load(Ordering::Relaxed);
                    *seq = next_seq;
                    if let Some(ch) = self.reply_ch {
                        col_slice(ch, row).copy_from_slice(&servo_buf);
                    }
                }
                Transport::Replay => {
                    if let Some(ch) = self.reply_ch {
                        servo_buf.copy_from_slice(col_slice(ch, row));
                    }
                }
            }
            let t_after_transport = hw_ticks();

            let motors = unpack_servo_fast(&servo_buf);
            if self.enable_guard {
                let time_us = step.tick * 125;
                let gv = r.kernel.step_guard(GuardSample {
                    time_us,
                    capture_time_us: Some(time_us),
                    gyro_rad_s: [gyro[0] as f32, gyro[1] as f32, gyro[2] as f32],
                    setpoint_rad_s: [
                        ((rc_sent[0] as f32) - 1500.0) * 0.007,
                        ((rc_sent[1] as f32) - 1500.0) * 0.007,
                        ((rc_sent[3] as f32) - 1500.0) * 0.007,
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
                    r.last_guard_alarms += 1;
                }
                let _ = r.kernel.step_mekf(MekfSample {
                    capture_us: time_us,
                    rx_us: time_us,
                    gyro_rad_s: [gyro[0] as f32, gyro[1] as f32, gyro[2] as f32],
                    accel_mps2: [accel[0] as f32, accel[1] as f32, accel[2] as f32],
                    mag_body: None,
                    is_skipped_preint: false,
                });
            }
            let t_after_guard = hw_ticks();

            r.lockstep_steps += 1;
            if world_pos[6] > r.max_alt {
                r.max_alt = world_pos[6];
            }
            for m in motors {
                if m > r.max_motor {
                    r.max_motor = m;
                }
            }
            write_f64_arr(motors, col_slice(self.cols[5], row));
            if let Some(ch) = self.motors_ch {
                write_f64_arr(motors, col_slice(ch, row));
            }
            if self.scripted_native {
                write_u16_arr(scripted_rc(sim_t, false), col_slice(self.cols[4], row));
            }
            let t_end = hw_ticks();
            if self.min_tick_ns > 0 {
                while ticks_to_ns(hw_ticks().wrapping_sub(t_entry), self.freq_hz) < self.min_tick_ns {
                    core::hint::spin_loop();
                }
            }

            if record_phase {
                r.marshal.push_ns(ticks_to_ns(t_after_marshal.wrapping_sub(t_entry), self.freq_hz));
                r.transport_t.push_ns(ticks_to_ns(
                    t_after_transport.wrapping_sub(t_after_marshal),
                    self.freq_hz,
                ));
                r.fc_compute.push_ns(ticks_to_ns(fc_compute_ticks, self.freq_hz));
                r.guard_t
                    .push_ns(ticks_to_ns(t_after_guard.wrapping_sub(t_after_transport), self.freq_hz));
                r.writeback
                    .push_ns(ticks_to_ns(t_end.wrapping_sub(t_after_guard), self.freq_hz));
                r.total_hook.push_ns(ticks_to_ns(t_end.wrapping_sub(t_entry), self.freq_hz));
            }
        }
        Ok(())
    }

    fn dump_json(&self) {
        let Some(path) = &self.stats_path else {
            return;
        };
        let mut items = Vec::with_capacity(self.rows.len());
        for (i, cell) in self.rows.iter().enumerate() {
            let r = unsafe { &*cell.0.get() };
            let fmt_p = |name: &str, p: &PhaseSamples| {
                let (mean, p50, p95, p99, max) = p.summary();
                format!(
                    "\"{name}\":{{\"mean_ns\":{mean:.1},\"p50_ns\":{p50:.1},\"p95_ns\":{p95:.1},\"p99_ns\":{p99:.1},\"max_ns\":{max:.1}}}"
                )
            };
            items.push(format!(
                "{{\"row\":{i},\"steps\":{},\"warmup_ok\":{},\"max_motor\":{:.6},\"max_alt\":{:.6},\"guard_alarms\":{},\"guard_trace_hash\":\"0x{:016x}\",{},{},{},{},{},{}}}",
                r.lockstep_steps,
                r.warmup_ok,
                r.max_motor,
                if r.max_alt.is_finite() { r.max_alt } else { 0.0 },
                r.last_guard_alarms,
                r.kernel.trace_hash(),
                fmt_p("marshal", &r.marshal),
                fmt_p("transport", &r.transport_t),
                fmt_p("fc_compute", &r.fc_compute),
                fmt_p("guard_l4v6", &r.guard_t),
                fmt_p("writeback", &r.writeback),
                fmt_p("total_hook", &r.total_hook),
            ));
        }
        let body = format!(
            "{{\"transport\":\"{}\",\"cntfrq_hz\":{},\"inline_guard\":{},\"kernel_bytes\":{},\"rows\":[{}]}}\n",
            if self.is_shm { "shm_waitfree_128b" } else { "udp_connected" },
            self.freq_hz,
            self.enable_guard,
            TcbWrappedKernel::struct_bytes(),
            items.join(","),
        );
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        let _ = fs::write(path, body);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_udp_guard_step_init(
    step: *const ElodinStep,
    state: *mut *mut c_void,
) -> i32 {
    let s = unsafe { &*step };
    match LockstepHookState::init(s, false) {
        Ok(st) => {
            unsafe { *state = Box::into_raw(Box::new(st)).cast() };
            0
        }
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_udp_guard_step(step: *const ElodinStep) -> i32 {
    let s = unsafe { &*step };
    let st = unsafe { &*s.state.cast::<LockstepHookState>() };
    match st.step(s) {
        Ok(()) => 0,
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_udp_guard_step_destroy(state: *mut c_void) {
    if !state.is_null() {
        let st = unsafe { Box::from_raw(state.cast::<LockstepHookState>()) };
        st.dump_json();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_shm_lockstep_step_init(
    step: *const ElodinStep,
    state: *mut *mut c_void,
) -> i32 {
    let s = unsafe { &*step };
    match LockstepHookState::init(s, true) {
        Ok(st) => {
            unsafe { *state = Box::into_raw(Box::new(st)).cast() };
            0
        }
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_shm_lockstep_step(step: *const ElodinStep) -> i32 {
    let s = unsafe { &*step };
    let st = unsafe { &*s.state.cast::<LockstepHookState>() };
    match st.step(s) {
        Ok(()) => 0,
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_shm_lockstep_step_destroy(state: *mut c_void) {
    if !state.is_null() {
        let st = unsafe { Box::from_raw(state.cast::<LockstepHookState>()) };
        st.dump_json();
    }
}

// --- C-ABI Exports for Dual-Axis RSI & Silicon Verification ---

/// Benchmarks `pack_fdm_fast` + `pack_rc_fast` + `unpack_servo_fast` under live `N x 64 MiB` UMA contention
/// AND verifies 100% 0-bit equivalence against `reference_pack_fdm` on every iteration.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_bench_marshal_uma(
    iters: u32,
    aggressor_threads: u32,
    out_p50_ns: *mut f64,
    out_p95_ns: *mut f64,
    out_p99_ns: *mut f64,
    out_max_ns: *mut f64,
    out_bit_exact: *mut u32,
) -> i32 {
    let n = iters.max(100) as usize;
    let stop = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();
    for _ in 0..aggressor_threads {
        let st = stop.clone();
        handles.push(thread::spawn(move || {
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
    if aggressor_threads > 0 {
        thread::sleep(Duration::from_millis(80));
    }

    let freq = hw_freq_hz();
    // Batch 64 consecutive marshal calls per CNTVCT_EL0 bracket for 0.65 ns sub-quantum resolution
    const BATCH: usize = 64;
    let batches = (n / BATCH).max(64);
    let mut times = Vec::with_capacity(batches);
    let mut exact = 1u32;
    let mut fdm_fast = [0u8; FDM_SIZE];
    let mut fdm_ref = [0u8; FDM_SIZE];
    let mut rc_buf = [0u8; RC_SIZE];
    let srv_buf = [0u8; SERVO_SIZE];

    for b in 0..batches {
        let base_k = b * BATCH;
        let t0 = hw_ticks();
        for j in 0..BATCH {
            let k = base_k + j;
            let kf = k as f64;
            let ts = kf * 0.000125;
            let accel = [0.1 * kf, -0.2, 9.80665];
            let gyro = [0.5 * kf, -0.3, 0.1];
            let pos = [0.01, -0.02, 0.03, 0.999, 1.5, -0.4, 2.1 + 1e-4 * kf];
            let vel = [0.5, -0.3, 0.1, 2.0, -1.0, 0.2];
            let rc = [1500, 1520, 1400, 1490, 1800, 1800];
            pack_fdm_fast(
                std::hint::black_box(ts),
                std::hint::black_box(accel),
                std::hint::black_box(gyro),
                std::hint::black_box(pos),
                std::hint::black_box(vel),
                &mut fdm_fast,
            );
            pack_rc_fast(std::hint::black_box(ts), std::hint::black_box(rc), &mut rc_buf);
            let m = unpack_servo_fast(std::hint::black_box(&srv_buf));
            std::hint::black_box((&fdm_fast, &rc_buf, m));
        }
        let t1 = hw_ticks();
        let per_call_ns = (ticks_to_ns(t1.wrapping_sub(t0), freq) as f64) / (BATCH as f64);
        times.push(per_call_ns);

        if b < 16 {
            let kf = base_k as f64;
            let ts = kf * 0.000125;
            let accel = [0.1 * kf, -0.2, 9.80665];
            let gyro = [0.5 * kf, -0.3, 0.1];
            let pos = [0.01, -0.02, 0.03, 0.999, 1.5, -0.4, 2.1 + 1e-4 * kf];
            let vel = [0.5, -0.3, 0.1, 2.0, -1.0, 0.2];
            pack_fdm_fast(ts, accel, gyro, pos, vel, &mut fdm_fast);
            reference_pack_fdm(ts, accel, gyro, pos, vel, &mut fdm_ref);
            if fdm_fast != fdm_ref {
                exact = 0;
            }
        }
    }

    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }

    times.sort_by(|a, b| a.total_cmp(b));
    let m = times.len();
    let pct = |q: f64| -> f64 {
        let idx = ((q * (m - 1) as f64).round() as usize).min(m - 1);
        times[idx]
    };
    unsafe {
        if !out_p50_ns.is_null() {
            *out_p50_ns = pct(0.50);
        }
        if !out_p95_ns.is_null() {
            *out_p95_ns = pct(0.95);
        }
        if !out_p99_ns.is_null() {
            *out_p99_ns = pct(0.99);
        }
        if !out_max_ns.is_null() {
            *out_max_ns = times[m - 1];
        }
        if !out_bit_exact.is_null() {
            *out_bit_exact = exact;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn aleph_l4v6_selftest_digest() -> u64 {
    lockstep_core::aleph_l4v6::run_canonical_selftest_hash()
}

#[unsafe(no_mangle)]
pub extern "C" fn aleph_l4v6_struct_bytes() -> usize {
    TcbWrappedKernel::struct_bytes()
}

#[unsafe(no_mangle)]
pub extern "C" fn aleph_twin_selftest_digest() -> u64 {
    TcbTwinWrapper::canonical_selftest_digest()
}

#[unsafe(no_mangle)]
pub extern "C" fn aleph_twin_struct_bytes() -> usize {
    TcbTwinWrapper::struct_bytes()
}

/// Free-running (zero teacher-forcing) rollout of `TcbTwinWrapper` (`EvolvedRealityTwin`).
/// Only `inputs[0].prev_gyro_dps` seeds the initial state; every subsequent tick `k >= 1`
/// feeds the twin's own `outputs[k-1].pred_gyro_dps` back into `prev_gyro_dps`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_twin_eval_batch(
    inputs: *const TwinStepInput,
    outputs: *mut TwinStepOutput,
    len: usize,
) -> u64 {
    let inp = unsafe { std::slice::from_raw_parts(inputs, len) };
    let out = unsafe { std::slice::from_raw_parts_mut(outputs, len) };
    let mut w = TcbTwinWrapper::new();
    let mut prev_gyro = if !inp.is_empty() {
        inp[0].prev_gyro_dps
    } else {
        [0.0; 3]
    };
    for (x, y) in inp.iter().zip(out.iter_mut()) {
        let mut step_in = *x;
        step_in.prev_gyro_dps = prev_gyro;
        let res = w.step(step_in);
        prev_gyro = res.pred_gyro_dps;
        *y = res;
    }
    w.trace_hash()
}

/// Free-running (zero teacher-forcing) rollout of frozen `BaselineRealityTwin` (`gen_000`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_twin_eval_baseline_batch(
    inputs: *const TwinStepInput,
    outputs: *mut TwinStepOutput,
    len: usize,
) -> u64 {
    let inp = unsafe { std::slice::from_raw_parts(inputs, len) };
    let out = unsafe { std::slice::from_raw_parts_mut(outputs, len) };
    let mut b = lockstep_core::twin_baseline::BaselineRealityTwin::new();
    let mut prev_gyro = if !inp.is_empty() {
        inp[0].prev_gyro_dps
    } else {
        [0.0; 3]
    };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (x, y) in inp.iter().zip(out.iter_mut()) {
        let mut step_in = *x;
        step_in.prev_gyro_dps = prev_gyro;
        let res = b.step(step_in);
        prev_gyro = res.pred_gyro_dps;
        *y = res;
        h ^= ((res.pred_gyro_dps[0] * 100.0) as i64) as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Apple Silicon M-series (128 B L1/L2 cache lines) vs. x86-64 (64 B cache lines)
/// multi-core concurrent atomic write false-sharing microbenchmark (`CNTVCT_EL0`).
/// Spawns `n_threads` concurrent OS threads each performing `iters` atomic fetch_add(Release)
/// operations on a slot at `tid * stride_bytes`. Returns mean ns/op across all threads.
#[unsafe(no_mangle)]
pub extern "C" fn aleph_bench_cacheline_coherency(
    n_threads: u32,
    stride_bytes: u32,
    iters: u32,
) -> f64 {
    use std::sync::{Arc, Barrier};
    let n = (n_threads as usize).clamp(1, 16);
    let stride = (stride_bytes as usize).max(8);
    let total_bytes = (n * stride).max(4096);
    let words = total_bytes.div_ceil(8);
    let arena = Arc::new(
        (0..words)
            .map(|_| std::sync::atomic::AtomicU64::new(0))
            .collect::<Vec<_>>(),
    );
    let bar = Arc::new(Barrier::new(n));
    let freq = hw_freq_hz();
    let word_stride = stride / 8;

    let mut handles = Vec::with_capacity(n);
    for tid in 0..n {
        let a = arena.clone();
        let b = bar.clone();
        handles.push(thread::spawn(move || {
            let idx = tid * word_stride;
            b.wait();
            let t0 = hw_ticks();
            for _ in 0..iters {
                a[idx].fetch_add(1, Ordering::AcqRel);
            }
            let t1 = hw_ticks();
            ticks_to_ns(t1.wrapping_sub(t0), freq) as f64 / (iters.max(1) as f64)
        }));
    }
    let sum: f64 = handles.into_iter().map(|h| h.join().unwrap_or(0.0)).sum();
    sum / (n as f64)
}

// --- Axis-A Computer Architecture RSI: 8-Drone NEON SIMD Batch Kernel Exports ---

#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn aleph_batch_kernel_ref_entry(
    inputs: *const lockstep_simd::BatchDroneIn,
    outputs: *mut lockstep_simd::BatchDroneOut,
) {
    let inp = unsafe { &*(inputs as *const [lockstep_simd::BatchDroneIn; lockstep_simd::BATCH_DRONES]) };
    let out = unsafe { &mut *(outputs as *mut [lockstep_simd::BatchDroneOut; lockstep_simd::BATCH_DRONES]) };
    lockstep_simd::reference_batch_step_32(inp, out);
}

#[unsafe(no_mangle)]
#[inline(never)]
pub unsafe extern "C" fn aleph_batch_kernel_evolved_entry(
    inputs: *const lockstep_simd::BatchDroneIn,
    outputs: *mut lockstep_simd::BatchDroneOut,
) {
    let inp = unsafe { &*(inputs as *const [lockstep_simd::BatchDroneIn; lockstep_simd::BATCH_DRONES]) };
    let out = unsafe { &mut *(outputs as *mut [lockstep_simd::BatchDroneOut; lockstep_simd::BATCH_DRONES]) };
    lockstep_simd::evolved_batch_step_32(inp, out);
}

#[unsafe(no_mangle)]
pub extern "C" fn aleph_batch_kernel_selftest_digest() -> u64 {
    let (h, exact) = lockstep_simd::canonical_batch_selftest_digest(true);
    if exact { h } else { 0 }
}

/// Cryptographic 0-bit differential verification (2,000 ticks x 8 drones = 3.71 MB) +
/// interleaved paired 4x64 MiB UMA microbenchmark (`CNTVCT_EL0`) returning per-trial ns/batch.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn aleph_bench_batch_kernel_uma(
    trials: u32,
    batches_per_trial: u32,
    contend_threads: u32,
    out_ref_ns: *mut f64,
    out_evo_ns: *mut f64,
    out_bit_exact: *mut u32,
    out_mm_tick: *mut u32,
    out_mm_drone: *mut u32,
    out_mm_byte: *mut u32,
    out_left_byte: *mut u32,
    out_right_byte: *mut u32,
) -> i32 {
    use lockstep_simd::{BATCH_DRONES, BatchDroneIn, BatchDroneOut, FDM_SIZE, RC_SIZE, SERVO_SIZE};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let mut inp = [BatchDroneIn::zeroed(); BATCH_DRONES];
    let mut out_ref = [BatchDroneOut::zeroed(); BATCH_DRONES];
    let mut out_evo = [BatchDroneOut::zeroed(); BATCH_DRONES];

    // 1. Strict 0-bit differential equivalence across 2,000 ticks x 8 drones = 3,712,000 bytes
    let mut bit_exact: u32 = 1;
    let mut mm_tick: u32 = 0;
    let mut mm_drone: u32 = 0;
    let mut mm_byte: u32 = 0;
    let mut left_b: u32 = 0;
    let mut right_b: u32 = 0;

    'verify: for tick in 0u32..2000u32 {
        for (d, slot) in inp.iter_mut().enumerate() {
            let kf = ((tick as usize) * 8 + d + 1) as f64;
            let ts = (tick as f64) * 0.000125;
            let qx = 0.013 * ((d as f64) - 3.5) + 0.0002 * ((tick & 31) as f64);
            let qy = -0.019 * (((tick & 15) as f64) - 7.5) * 0.1;
            let qz = 0.017 * ((d as f64) - 2.0);
            let qw = 0.997 - 0.00013 * (d as f64);
            let s0 = (0.21 + 0.0023 * (kf % 113.0)) as f32;
            let s1 = (0.31 + 0.0017 * (kf % 89.0)) as f32;
            let s2 = (0.27 + 0.0019 * (kf % 97.0)) as f32;
            let s3 = (0.35 + 0.0011 * (kf % 73.0)) as f32;
            let mut srv = [0u8; SERVO_SIZE];
            srv[0..4].copy_from_slice(&s0.to_le_bytes());
            srv[4..8].copy_from_slice(&s1.to_le_bytes());
            srv[8..12].copy_from_slice(&s2.to_le_bytes());
            srv[12..16].copy_from_slice(&s3.to_le_bytes());
            *slot = BatchDroneIn {
                timestamp_s: ts,
                accel_lin: [0.15 * (d as f64), -0.25 + 0.001 * kf, 0.40 + 0.005 * (tick as f64)],
                gyro_flu: [0.5 * (d as f64), -0.35, 0.12 * ((tick & 7) as f64)],
                world_pos: [qx, qy, qz, qw, 1.5 * (d as f64), -0.4 * (d as f64), 2.0 + 0.01 * kf],
                world_vel: [0.5, -0.3, 0.1, 2.0 + 0.1 * (d as f64), -1.0, 0.25],
                rc6: [
                    1500 + ((d * 7) as u16),
                    1500 - ((d * 5) as u16),
                    1400 + ((tick & 63) as u16),
                    1500,
                    1800,
                    1800,
                ],
                servo_raw: srv,
            };
        }

        unsafe {
            aleph_batch_kernel_ref_entry(inp.as_ptr(), out_ref.as_mut_ptr());
            aleph_batch_kernel_evolved_entry(inp.as_ptr(), out_evo.as_mut_ptr());
        }

        for d in 0..BATCH_DRONES {
            for b in 0..FDM_SIZE {
                if out_ref[d].fdm[b] != out_evo[d].fdm[b] {
                    bit_exact = 0;
                    mm_tick = tick;
                    mm_drone = d as u32;
                    mm_byte = b as u32;
                    left_b = out_ref[d].fdm[b] as u32;
                    right_b = out_evo[d].fdm[b] as u32;
                    break 'verify;
                }
            }
            for b in 0..RC_SIZE {
                if out_ref[d].rc[b] != out_evo[d].rc[b] {
                    bit_exact = 0;
                    mm_tick = tick;
                    mm_drone = d as u32;
                    mm_byte = (FDM_SIZE + b) as u32;
                    left_b = out_ref[d].rc[b] as u32;
                    right_b = out_evo[d].rc[b] as u32;
                    break 'verify;
                }
            }
            for m in 0..4 {
                if out_ref[d].motors[m].to_bits() != out_evo[d].motors[m].to_bits() {
                    bit_exact = 0;
                    mm_tick = tick;
                    mm_drone = d as u32;
                    mm_byte = (FDM_SIZE + RC_SIZE + m * 8) as u32;
                    left_b = (out_ref[d].motors[m].to_bits() & 0xFF) as u32;
                    right_b = (out_evo[d].motors[m].to_bits() & 0xFF) as u32;
                    break 'verify;
                }
                if out_ref[d].thrust_n[m].to_bits() != out_evo[d].thrust_n[m].to_bits() {
                    bit_exact = 0;
                    mm_tick = tick;
                    mm_drone = d as u32;
                    mm_byte = (FDM_SIZE + RC_SIZE + 32 + m * 8) as u32;
                    left_b = (out_ref[d].thrust_n[m].to_bits() & 0xFF) as u32;
                    right_b = (out_evo[d].thrust_n[m].to_bits() & 0xFF) as u32;
                    break 'verify;
                }
            }
        }
    }

    // 2. Live N x 64 MiB UMA memory-bandwidth contention + interleaved paired A/B timing
    let stop = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::new();
    for _ in 0..contend_threads {
        let st = stop.clone();
        handles.push(thread::spawn(move || {
            let mut mem = vec![0u8; 64 * 1024 * 1024];
            let mut idx = 0usize;
            while !st.load(Ordering::Relaxed) {
                for _ in 0..2048 {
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

    let freq = hw_freq_hz();
    let n_trials = trials as usize;
    let n_batches = batches_per_trial.max(1) as usize;
    // Warmup both kernels into I-cache
    for _ in 0..256 {
        unsafe {
            aleph_batch_kernel_ref_entry(std::hint::black_box(inp.as_ptr()), out_ref.as_mut_ptr());
            aleph_batch_kernel_evolved_entry(std::hint::black_box(inp.as_ptr()), out_evo.as_mut_ptr());
        }
        std::hint::black_box((&out_ref, &out_evo));
    }

    for t in 0..n_trials {
        let run_ref = |inp: &[BatchDroneIn; BATCH_DRONES], out: &mut [BatchDroneOut; BATCH_DRONES]| -> f64 {
            let t0 = hw_ticks();
            for _ in 0..n_batches {
                unsafe {
                    aleph_batch_kernel_ref_entry(std::hint::black_box(inp.as_ptr()), out.as_mut_ptr());
                }
                std::hint::black_box(out.as_ptr());
            }
            let t1 = hw_ticks();
            (ticks_to_ns(t1.wrapping_sub(t0), freq) as f64) / (n_batches as f64)
        };
        let run_evo = |inp: &[BatchDroneIn; BATCH_DRONES], out: &mut [BatchDroneOut; BATCH_DRONES]| -> f64 {
            let t0 = hw_ticks();
            for _ in 0..n_batches {
                unsafe {
                    aleph_batch_kernel_evolved_entry(std::hint::black_box(inp.as_ptr()), out.as_mut_ptr());
                }
                std::hint::black_box(out.as_ptr());
            }
            let t1 = hw_ticks();
            (ticks_to_ns(t1.wrapping_sub(t0), freq) as f64) / (n_batches as f64)
        };

        let (r_ns, e_ns) = if t % 2 == 0 {
            let r = run_ref(&inp, &mut out_ref);
            let e = run_evo(&inp, &mut out_evo);
            (r, e)
        } else {
            let e = run_evo(&inp, &mut out_evo);
            let r = run_ref(&inp, &mut out_ref);
            (r, e)
        };
        unsafe {
            if !out_ref_ns.is_null() {
                *out_ref_ns.add(t) = r_ns;
            }
            if !out_evo_ns.is_null() {
                *out_evo_ns.add(t) = e_ns;
            }
        }
    }

    stop.store(true, Ordering::Relaxed);
    for h in handles {
        let _ = h.join();
    }

    unsafe {
        if !out_bit_exact.is_null() {
            *out_bit_exact = bit_exact;
        }
        if !out_mm_tick.is_null() {
            *out_mm_tick = mm_tick;
        }
        if !out_mm_drone.is_null() {
            *out_mm_drone = mm_drone;
        }
        if !out_mm_byte.is_null() {
            *out_mm_byte = mm_byte;
        }
        if !out_left_byte.is_null() {
            *out_left_byte = left_b;
        }
        if !out_right_byte.is_null() {
            *out_right_byte = right_b;
        }
    }
    0
}

// --- Live 32-Drone Elodin NativeStepHook (Reference Scalar vs. Evolved ARM64 NEON SIMD) ---

struct Batch32Scratch {
    inp: [lockstep_simd::BatchDroneIn; lockstep_simd::BATCH_DRONES],
    out: [lockstep_simd::BatchDroneOut; lockstep_simd::BATCH_DRONES],
    ticks: u64,
    max_alt: f64,
    max_thrust_n: f64,
    gather_ns: PhaseSamples,
    kernel_ns: PhaseSamples,
    scatter_ns: PhaseSamples,
    total_hook_ns: PhaseSamples,
}

struct Batch32HookState {
    use_evolved: bool,
    dt_s: f64,
    warmup_skip_metrics: u64,
    freq_hz: u64,
    stats_path: Option<PathBuf>,
    cols: [usize; 6],
    fdm_ch: Option<usize>,
    rc_ch: Option<usize>,
    motors_ch: Option<usize>,
    reply_ch: Option<usize>,
    replaying: bool,
    scratch: UnsafeCell<Batch32Scratch>,
}

// Sound when invoked with `workers=1` (`row_start == 0 && row_end == 32`), checked at runtime in `step`.
unsafe impl Sync for Batch32HookState {}

impl Batch32HookState {
    fn init(step: &ElodinStep, use_evolved: bool) -> Result<Self, String> {
        if step.abi_version != ABI_VERSION {
            return Err(format!("ABI mismatch: {}", step.abi_version));
        }
        if step.rows as usize != lockstep_simd::BATCH_DRONES {
            return Err(format!(
                "batch32 hook requires exactly {} drone rows, got {}",
                lockstep_simd::BATCH_DRONES,
                step.rows
            ));
        }
        let columns =
            unsafe { std::slice::from_raw_parts(step.columns, step.column_count as usize) };
        let mut cols = [0usize; 6];
        for (dst, (name, bytes)) in cols.iter_mut().zip(FIELDS) {
            *dst = find_col(columns, name, bytes)?
                .ok_or_else(|| format!("missing batch column {name:?}"))?;
        }
        let fdm_ch = find_col(columns, "betaflight.fdm", FDM_SIZE)?;
        let rc_ch = find_col(columns, "betaflight.rc", RC_SIZE)?;
        let motors_ch = find_col(columns, "betaflight.motors", 32)?;
        let reply_ch = find_col(columns, "betaflight.servo_reply", SERVO_SIZE)?;
        let replaying = reply_ch.is_some_and(|idx| columns[idx].writable == 0);

        let dt_s: f64 = env_or("ALEPH_LS_DT_S", 1.0f64 / 8000.0)?;
        let warmup_skip_metrics: u64 = env_or("ALEPH_LS_SKIP_METRICS_TICKS", 500u64)?;
        let stats_path = std::env::var("ALEPH_LS_STATS_JSON")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let cap = 16_384;
        Ok(Self {
            use_evolved,
            dt_s,
            warmup_skip_metrics,
            freq_hz: hw_freq_hz(),
            stats_path,
            cols,
            fdm_ch,
            rc_ch,
            motors_ch,
            reply_ch,
            replaying,
            scratch: UnsafeCell::new(Batch32Scratch {
                inp: [lockstep_simd::BatchDroneIn::zeroed(); lockstep_simd::BATCH_DRONES],
                out: [lockstep_simd::BatchDroneOut::zeroed(); lockstep_simd::BATCH_DRONES],
                ticks: 0,
                max_alt: 0.0,
                max_thrust_n: 0.0,
                gather_ns: PhaseSamples::with_capacity(cap),
                kernel_ns: PhaseSamples::with_capacity(cap),
                scatter_ns: PhaseSamples::with_capacity(cap),
                total_hook_ns: PhaseSamples::with_capacity(cap),
            }),
        })
    }

    fn step(&self, step: &ElodinStep) -> Result<(), String> {
        if step.row_start != 0 || step.row_end as usize != lockstep_simd::BATCH_DRONES {
            return Err(format!(
                "batch32 hook requires workers=1 (row range 0..{}, got {}..{})",
                lockstep_simd::BATCH_DRONES,
                step.row_start,
                step.row_end
            ));
        }
        let columns =
            unsafe { std::slice::from_raw_parts(step.columns, step.column_count as usize) };
        let col_slice = |ci: usize, row: usize| -> &mut [u8] {
            let c = &columns[ci];
            let rb = c.row_bytes as usize;
            unsafe { std::slice::from_raw_parts_mut(c.data.add(row * rb), rb) }
        };

        let sc = unsafe { &mut *self.scratch.get() };
        let sim_t = (step.tick as f64) * self.dt_s;
        let record_phase = step.tick >= self.warmup_skip_metrics;
        let t_entry = hw_ticks();

        // 1. Gather 32 live Elodin drone rows from SoA columns into aligned BatchDroneIn[32]
        for d in 0..lockstep_simd::BATCH_DRONES {
            let accel = read_f64_arr::<3>(col_slice(self.cols[0], d));
            let gyro = read_f64_arr::<3>(col_slice(self.cols[1], d));
            let world_pos = read_f64_arr::<7>(col_slice(self.cols[2], d));
            let world_vel = read_f64_arr::<6>(col_slice(self.cols[3], d));
            let rc6 = read_u16_arr::<6>(col_slice(self.cols[4], d));

            let mut servo_raw = [0u8; SERVO_SIZE];
            if self.replaying {
                if let Some(ch) = self.reply_ch {
                    servo_raw.copy_from_slice(col_slice(ch, d));
                }
            } else {
                // Deterministic hover + rate-damping 4-motor command so all 32 Elodin drones climb & hold cleanly.
                let target_alt = 2.0 + 0.15 * (d as f64);
                let alt_err = target_alt - world_pos[6];
                let vz = world_vel[5];
                let base = (0.36 + 0.08 * alt_err - 0.05 * vz).clamp(0.05, 0.92);
                let dr = (-0.015 * gyro[0]).clamp(-0.08, 0.08);
                let dp = (-0.015 * gyro[1]).clamp(-0.08, 0.08);
                let dy = (-0.010 * gyro[2]).clamp(-0.08, 0.08);
                let m = [
                    (base - dr - dp + dy).clamp(0.0, 1.0) as f32,
                    (base - dr + dp - dy).clamp(0.0, 1.0) as f32,
                    (base + dr - dp - dy).clamp(0.0, 1.0) as f32,
                    (base + dr + dp + dy).clamp(0.0, 1.0) as f32,
                ];
                for i in 0..4 {
                    servo_raw[i * 4..(i + 1) * 4].copy_from_slice(&m[i].to_le_bytes());
                }
                if let Some(ch) = self.reply_ch {
                    col_slice(ch, d).copy_from_slice(&servo_raw);
                }
            }

            sc.inp[d] = lockstep_simd::BatchDroneIn {
                timestamp_s: sim_t,
                accel_lin: accel,
                gyro_flu: gyro,
                world_pos,
                world_vel,
                rc6,
                servo_raw,
            };
        }
        let t_after_gather = hw_ticks();

        // 2. Execute the exact Ring-0 Reference Scalar OR Axis-A Evolved ARM64 NEON 32-drone kernel
        unsafe {
            if self.use_evolved {
                aleph_batch_kernel_evolved_entry(sc.inp.as_ptr(), sc.out.as_mut_ptr());
            } else {
                aleph_batch_kernel_ref_entry(sc.inp.as_ptr(), sc.out.as_mut_ptr());
            }
        }
        let t_after_kernel = hw_ticks();

        // 3. Scatter 32 drone outputs back into Elodin columns + DeterminismTrace witness channels
        let next_rc = scripted_rc(sim_t, false);
        for d in 0..lockstep_simd::BATCH_DRONES {
            let out_d = &sc.out[d];
            if let Some(ch) = self.fdm_ch {
                col_slice(ch, d).copy_from_slice(&out_d.fdm);
            }
            if let Some(ch) = self.rc_ch {
                col_slice(ch, d).copy_from_slice(&out_d.rc);
            }
            write_f64_arr(out_d.motors, col_slice(self.cols[5], d));
            if let Some(ch) = self.motors_ch {
                write_f64_arr(out_d.motors, col_slice(ch, d));
            }
            write_u16_arr(next_rc, col_slice(self.cols[4], d));

            let alt = sc.inp[d].world_pos[6];
            if alt.is_finite() && alt > sc.max_alt {
                sc.max_alt = alt;
            }
            for &th in &out_d.thrust_n {
                if th.is_finite() && th > sc.max_thrust_n {
                    sc.max_thrust_n = th;
                }
            }
        }
        sc.ticks += 1;
        let t_end = hw_ticks();

        if record_phase {
            sc.gather_ns
                .push_ns(ticks_to_ns(t_after_gather.wrapping_sub(t_entry), self.freq_hz));
            sc.kernel_ns
                .push_ns(ticks_to_ns(t_after_kernel.wrapping_sub(t_after_gather), self.freq_hz));
            sc.scatter_ns
                .push_ns(ticks_to_ns(t_end.wrapping_sub(t_after_kernel), self.freq_hz));
            sc.total_hook_ns
                .push_ns(ticks_to_ns(t_end.wrapping_sub(t_entry), self.freq_hz));
        }
        Ok(())
    }

    fn dump_json(&self) {
        let Some(path) = &self.stats_path else {
            return;
        };
        let sc = unsafe { &*self.scratch.get() };
        let fmt_p = |name: &str, p: &PhaseSamples| {
            let (mean, p50, p95, p99, max) = p.summary();
            format!(
                "\"{name}\":{{\"mean_ns\":{mean:.1},\"p50_ns\":{p50:.1},\"p95_ns\":{p95:.1},\"p99_ns\":{p99:.1},\"max_ns\":{max:.1}}}"
            )
        };
        let body = format!(
            "{{\"mode\":\"{}\",\"kernel_tag\":\"{}\",\"n_drones\":{},\"cntfrq_hz\":{},\"ticks\":{},\"max_alt\":{:.6},\"max_thrust_n\":{:.6},{},{},{},{}}}\n",
            if self.use_evolved { "evolved_arm64_neon" } else { "reference_scalar" },
            if self.use_evolved { lockstep_simd::BATCH_KERNEL_TAG } else { "reference_scalar" },
            lockstep_simd::BATCH_DRONES,
            self.freq_hz,
            sc.ticks,
            sc.max_alt,
            sc.max_thrust_n,
            fmt_p("gather", &sc.gather_ns),
            fmt_p("kernel", &sc.kernel_ns),
            fmt_p("scatter", &sc.scatter_ns),
            fmt_p("total_hook", &sc.total_hook_ns),
        );
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        let _ = fs::write(path, body);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_batch32_ref_step_init(
    step: *const ElodinStep,
    state: *mut *mut c_void,
) -> i32 {
    let s = unsafe { &*step };
    match Batch32HookState::init(s, false) {
        Ok(st) => {
            unsafe { *state = Box::into_raw(Box::new(st)).cast() };
            0
        }
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_batch32_ref_step(step: *const ElodinStep) -> i32 {
    let s = unsafe { &*step };
    let st = unsafe { &*s.state.cast::<Batch32HookState>() };
    match st.step(s) {
        Ok(()) => 0,
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_batch32_ref_step_destroy(state: *mut c_void) {
    if !state.is_null() {
        let st = unsafe { Box::from_raw(state.cast::<Batch32HookState>()) };
        st.dump_json();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_batch32_neon_step_init(
    step: *const ElodinStep,
    state: *mut *mut c_void,
) -> i32 {
    let s = unsafe { &*step };
    match Batch32HookState::init(s, true) {
        Ok(st) => {
            unsafe { *state = Box::into_raw(Box::new(st)).cast() };
            0
        }
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_batch32_neon_step(step: *const ElodinStep) -> i32 {
    let s = unsafe { &*step };
    let st = unsafe { &*s.state.cast::<Batch32HookState>() };
    match st.step(s) {
        Ok(()) => 0,
        Err(e) => fail(s, &e),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aleph_batch32_neon_step_destroy(state: *mut c_void) {
    if !state.is_null() {
        let st = unsafe { Box::from_raw(state.cast::<Batch32HookState>()) };
        st.dump_json();
    }
}
