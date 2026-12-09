//! Bit-exact integration of the dual-SGM-certified `aleph-godel` `l4v6_001` `#![no_std]` kernel.
//! Preserves exact cross-silicon FNV-1a trace digest `0x356b22ea45b7fda8`.

pub mod baseline_gen0;
pub mod clock;
pub mod evolved;
pub mod types;

use baseline_gen0::{Gen0Kernel, quat_normalize};
use evolved::EvolvedKernel;
use libm::{sqrtf, tanf};
use types::{
    GuardSample, GuardVerdict, KernelConfig, MekfOutput, MekfSample, RecoveryCmd, RecoveryInput,
};

pub const MAX_KERNEL_STRUCT_BYTES: usize = 6144;
const _: () = assert!(core::mem::size_of::<EvolvedKernel>() <= MAX_KERNEL_STRUCT_BYTES);

#[derive(Debug, Clone, Copy)]
pub struct TcbWrappedKernel {
    inner: EvolvedKernel,
    trace_hash: u64,
    ticks: u64,
}

impl TcbWrappedKernel {
    pub fn new(cfg: KernelConfig) -> Self {
        Self {
            inner: EvolvedKernel::new(cfg),
            trace_hash: 0xcbf2_9ce4_8422_2325,
            ticks: 0,
        }
    }

    pub const fn genome_tag() -> &'static str {
        EvolvedKernel::GENOME_TAG
    }

    pub const fn struct_bytes() -> usize {
        core::mem::size_of::<Self>()
    }

    pub fn trace_hash(&self) -> u64 {
        self.trace_hash
    }

    pub fn ticks(&self) -> u64 {
        self.ticks
    }

    #[inline]
    fn mix_u64(&mut self, x: u64) {
        self.trace_hash ^= x;
        self.trace_hash = self.trace_hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    pub fn step_guard(&mut self, sample: GuardSample) -> GuardVerdict {
        let mut v = self.inner.step_guard(sample);
        v.aoi_ms = sanitize_nonneg(v.aoi_ms, 5000.0);
        v.sr_wealth = sanitize_nonneg(v.sr_wealth, 1.0e9);
        v.timing_score = sanitize_nonneg(v.timing_score, 100.0);
        v.phase_score = sanitize_nonneg(v.phase_score, 100.0);
        v.plant_score = sanitize_nonneg(v.plant_score, 100.0);
        v.combined_score = sanitize_nonneg(v.combined_score, 200.0);
        v.clock_skew_ppm = if v.clock_skew_ppm.is_finite() {
            v.clock_skew_ppm.clamp(-500.0, 500.0)
        } else {
            0.0
        };
        self.ticks = self.ticks.saturating_add(1);
        self.mix_u64(v.time_us);
        self.mix_u64(((v.aoi_ms * 100.0) as i64) as u64);
        self.mix_u64(((v.sr_wealth.min(1.0e6) * 10.0) as i64) as u64);
        self.mix_u64(v.root_cause as u64);
        self.mix_u64(if v.alarm { 1 } else { 0 });
        v
    }

    pub fn step_mekf(&mut self, sample: MekfSample) -> MekfOutput {
        let mut out = self.inner.step_mekf(sample);
        out.q_hat = quat_normalize(out.q_hat);
        for i in 0..3 {
            if !out.b_hat[i].is_finite() {
                out.b_hat[i] = 0.0;
            }
            out.b_hat[i] = out.b_hat[i].clamp(-2.0, 2.0);
        }
        out.cov_packed6 = sanitize_cov_packed6(out.cov_packed6);
        out.aoi_ms = sanitize_nonneg(out.aoi_ms, 5000.0);
        self.mix_u64(((out.q_hat[0] * 10_000.0) as i64) as u64);
        self.mix_u64(((out.q_hat[1] * 10_000.0) as i64) as u64);
        self.mix_u64(((out.q_hat[2] * 10_000.0) as i64) as u64);
        self.mix_u64(((out.q_hat[3] * 10_000.0) as i64) as u64);
        self.mix_u64(((out.cov_packed6[0] * 10_000.0) as i64) as u64);
        out
    }

    pub fn step_recovery(&self, inp: RecoveryInput) -> RecoveryCmd {
        if !inp.engage {
            let ax = sanitize_finite(inp.nominal_accel_xy[0], 0.0);
            let ay = sanitize_finite(inp.nominal_accel_xy[1], 0.0);
            return RecoveryCmd {
                engaged: false,
                accel_xy: [ax, ay],
                lift_margin: 1.0,
                barrier_value: sanitize_finite(
                    inp.corridor_half_width_m - inp.pos_err_xy[1].abs(),
                    0.0,
                ),
            };
        }
        let mut cmd = self.inner.step_recovery(inp);
        let g = sanitize_finite(inp.gravity_mps2, 9.81).max(1.0);
        let max_tilt = sanitize_finite(inp.max_tilt_rad, 0.52).clamp(0.10, 0.58);
        let a_max = g * tanf(max_tilt);
        let mut ax = sanitize_finite(cmd.accel_xy[0], 0.0);
        let mut ay = sanitize_finite(cmd.accel_xy[1], 0.0);
        let mag = sqrtf(ax * ax + ay * ay);
        if mag > a_max && mag > 1e-6 {
            let sc = a_max / mag;
            ax *= sc;
            ay *= sc;
        }
        let final_mag = sqrtf(ax * ax + ay * ay);
        cmd.engaged = true;
        cmd.accel_xy = [ax, ay];
        cmd.lift_margin = g / sqrtf(g * g + final_mag * final_mag);
        cmd.barrier_value = sanitize_finite(cmd.barrier_value, 0.0);
        cmd
    }
}

/// Canonical deterministic 2,000-tick cross-silicon self-test vector (`0x356b22ea45b7fda8`).
pub fn run_canonical_selftest_hash() -> u64 {
    let cfg = KernelConfig {
        sample_hz: 800.0,
        arl_threshold_b: 120.0,
        ..KernelConfig::default()
    };
    let mut k = TcbWrappedKernel::new(cfg);
    for tick in 0..2000u64 {
        let cap_us = tick * 1250;
        let delay_us = if (900..1300).contains(&tick) {
            (tick - 900) * 1250
        } else {
            0
        };
        let rx_us = cap_us + delay_us;
        let t = (tick as f32) * 0.00125;
        let gx = 0.25 * libm::sinf(4.0 * t);
        let gy = 0.20 * libm::cosf(3.0 * t);
        let gz = 0.10 * libm::sinf(2.0 * t);
        let v = k.step_guard(GuardSample {
            time_us: rx_us,
            capture_time_us: Some(cap_us),
            gyro_rad_s: [gx, gy, gz],
            setpoint_rad_s: [gx, gy, gz],
            motors_norm: [0.42, 0.42, 0.42, 0.42],
            applied_pid_sum: None,
            outer_cmd_xy: Some([0.0, if delay_us > 0 { 1.2 } else { -0.4 }]),
            outer_ideal_xy: Some([0.0, -0.4]),
            emc_mhz: Some(if delay_us > 0 { 665.0 } else { 2133.0 }),
            heartbeat_gap_ms: if delay_us > 0 { 20.0 } else { 1.25 },
        });
        let _m = k.step_mekf(MekfSample {
            capture_us: cap_us,
            rx_us,
            gyro_rad_s: [gx, gy, gz],
            accel_mps2: [0.0, 0.0, 9.81],
            mag_body: Some([0.4, 0.0, -0.9]),
            is_skipped_preint: (900..1150).contains(&tick),
        });
        let _r = k.step_recovery(RecoveryInput {
            engage: v.alarm,
            root_cause: v.root_cause,
            aoi_ms: v.aoi_ms,
            sr_wealth: v.sr_wealth,
            plant_score: v.plant_score,
            pos_err_xy: [0.0, 0.65],
            vel_xy: [1.5, 0.9],
            nominal_accel_xy: [0.5, 1.1],
            corridor_half_width_m: 1.25,
            gravity_mps2: 9.81,
            max_tilt_rad: 0.52,
        });
    }
    k.trace_hash()
}

pub fn run_gen0_selftest_hash() -> u64 {
    let cfg = KernelConfig {
        sample_hz: 800.0,
        arl_threshold_b: 120.0,
        ..KernelConfig::default()
    };
    let mut g = Gen0Kernel::new(cfg);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for tick in 0..2000u64 {
        let cap_us = tick * 1250;
        let rx_us = cap_us + if (900..1300).contains(&tick) { (tick - 900) * 1250 } else { 0 };
        let v = g.step_guard(GuardSample {
            time_us: rx_us,
            capture_time_us: Some(cap_us),
            gyro_rad_s: [0.1, -0.1, 0.05],
            setpoint_rad_s: [0.1, -0.1, 0.05],
            motors_norm: [0.42, 0.42, 0.42, 0.42],
            applied_pid_sum: None,
            outer_cmd_xy: None,
            outer_ideal_xy: None,
            emc_mhz: None,
            heartbeat_gap_ms: 1.25,
        });
        h ^= v.root_cause as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[inline]
fn sanitize_finite(x: f32, fallback: f32) -> f32 {
    if x.is_finite() { x } else { fallback }
}

#[inline]
fn sanitize_nonneg(x: f32, hi: f32) -> f32 {
    if x.is_finite() && x >= 0.0 { x.min(hi) } else { 0.0 }
}

#[inline]
fn sanitize_cov_packed6(c: [f32; 6]) -> [f32; 6] {
    let p00 = sanitize_nonneg(c[0], 10.0).max(1e-6);
    let p11 = sanitize_nonneg(c[3], 10.0).max(1e-6);
    let p22 = sanitize_nonneg(c[5], 10.0).max(1e-6);
    let max10 = 0.45 * sqrtf(p00 * p11);
    let max20 = 0.45 * sqrtf(p00 * p22);
    let max21 = 0.45 * sqrtf(p11 * p22);
    let p10 = types::clamp_f32(sanitize_finite(c[1], 0.0), -max10, max10);
    let p20 = types::clamp_f32(sanitize_finite(c[2], 0.0), -max20, max20);
    let p21 = types::clamp_f32(sanitize_finite(c[4], 0.0), -max21, max21);
    [p00, p10, p20, p11, p21, p22]
}
