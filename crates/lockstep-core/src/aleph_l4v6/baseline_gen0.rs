//! Immutable frozen Generation 0 (`gen_000`) flight kernel:
//! Faithful `#![no_std]` baseline combining:
//! 1. `aleph-margin v1.0.0` 3-channel + Ramdas Shiryaev-Roberts E-Detector + 3-param Budget-CBLF
//! 2. Upstream Elodin `fsw/mekf/src/main.rs` + `fsw/roci/adcs/src/mekf.rs` fixed-dt attitude filter

use super::clock::ClockSkewFilter;
use super::types::{
    GuardSample, GuardVerdict, KernelConfig, MekfOutput, MekfSample, RecoveryCmd, RecoveryInput,
    RootCause,
};
use libm::{cosf, expf, sinf, sqrtf, tanf};

const WH_K: usize = 32;

#[derive(Debug, Clone, Copy)]
pub struct Gen0Kernel {
    cfg: KernelConfig,
    // Ch1: timing
    nominal_dt_us: f32,
    last_time_us: Option<u64>,
    skew: ClockSkewFilter,
    wh_ring: [u8; WH_K],
    wh_idx: usize,
    wh_sum: u8,
    single_clock_lag_ms: f32,
    // Ch2: phase
    prev_gyro: [f32; 3],
    prev_sp: [f32; 3],
    d_gyro_lpf: [f32; 3],
    d_sp_lpf: [f32; 3],
    has_prev_phase: bool,
    outer_rev_ema: f32,
    // Ch3: WARP rigid-body residual
    motor_filt: [f32; 4],
    warp_prev_gyro: [f32; 3],
    warp_has_prev: bool,
    warp_active_n: u32,
    warp_base_mean: f32,
    warp_base_m2: f32,
    // Ch4: Ramdas Shiryaev-Roberts e-detector
    block_elapsed_us: u64,
    block_score_sum: f32,
    block_excit_sum: f32,
    block_samples: u32,
    calib_n: u32,
    calib_mean: f32,
    calib_m2: f32,
    sr_wealth: f32,
    clean_streak: u16,
    alarm_active: bool,
    // Upstream fixed-dt MEKF state
    q_hat: [f32; 4],
    b_hat: [f32; 3],
    p_diag: [f32; 3],
    b_diag: [f32; 3],
    mekf_skew: ClockSkewFilter,
    mekf_preint_count: u32,
}

impl Gen0Kernel {
    pub fn new(cfg: KernelConfig) -> Self {
        let hz = if cfg.sample_hz > 10.0 { cfg.sample_hz } else { 1000.0 };
        Self {
            cfg,
            nominal_dt_us: 1_000_000.0 / hz,
            last_time_us: None,
            skew: ClockSkewFilter::new(200),
            wh_ring: [0; WH_K],
            wh_idx: 0,
            wh_sum: 0,
            single_clock_lag_ms: 0.0,
            prev_gyro: [0.0; 3],
            prev_sp: [0.0; 3],
            d_gyro_lpf: [0.0; 3],
            d_sp_lpf: [0.0; 3],
            has_prev_phase: false,
            outer_rev_ema: 0.0,
            motor_filt: [0.0; 4],
            warp_prev_gyro: [0.0; 3],
            warp_has_prev: false,
            warp_active_n: 0,
            warp_base_mean: 0.0,
            warp_base_m2: 0.0,
            block_elapsed_us: 0,
            block_score_sum: 0.0,
            block_excit_sum: 0.0,
            block_samples: 0,
            calib_n: 0,
            calib_mean: 0.15,
            calib_m2: 0.0,
            sr_wealth: 0.0,
            clean_streak: 0,
            alarm_active: false,
            q_hat: [0.0, 0.0, 0.0, 1.0],
            b_hat: [0.0; 3],
            p_diag: [0.04, 0.04, 0.04],
            b_diag: [0.002, 0.002, 0.002],
            mekf_skew: ClockSkewFilter::new(200),
            mekf_preint_count: 0,
        }
    }

    pub fn step_guard(&mut self, s: GuardSample) -> GuardVerdict {
        let valid = s.gyro_rad_s.iter().all(|v| v.is_finite())
            && s.setpoint_rad_s.iter().all(|v| v.is_finite())
            && s.motors_norm.iter().all(|v| v.is_finite());
        if !valid {
            return GuardVerdict {
                time_us: s.time_us,
                aoi_ms: 0.0,
                sr_wealth: self.sr_wealth,
                timing_score: 0.0,
                phase_score: 0.0,
                plant_score: 0.0,
                combined_score: 0.0,
                clock_skew_ppm: 0.0,
                root_cause: RootCause::InvalidInput,
                alarm: true,
            };
        }

        // 1. Timing channel
        let dt_us = match self.last_time_us {
            None => {
                self.last_time_us = Some(s.time_us);
                self.nominal_dt_us
            }
            Some(prev) => {
                self.last_time_us = Some(s.time_us);
                if s.time_us > prev {
                    ((s.time_us - prev) as f32).min(2_000_000.0)
                } else {
                    self.nominal_dt_us
                }
            }
        };
        let dt_ratio = dt_us / self.nominal_dt_us;
        let overrun = if dt_ratio > 1.35 { 1u8 } else { 0u8 };
        let idx = self.wh_idx & (WH_K - 1);
        self.wh_sum = self.wh_sum.saturating_sub(self.wh_ring[idx]).saturating_add(overrun);
        self.wh_ring[idx] = overrun;
        self.wh_idx = (idx + 1) & (WH_K - 1);

        let (aoi_ms, skew_ppm) = if let Some(cap) = s.capture_time_us {
            let est = self.skew.update(cap, s.time_us);
            (est.true_aoi_ms, est.skew_ppm)
        } else {
            let ex = (dt_us - self.nominal_dt_us).max(0.0) * 1e-3;
            self.single_clock_lag_ms = (self.single_clock_lag_ms * 0.96 + ex).min(2000.0);
            (self.single_clock_lag_ms, 0.0)
        };
        let excess_aoi = (aoi_ms - self.cfg.nominal_aoi_ms).max(0.0);
        let emc_p = match s.emc_mhz {
            Some(e) if e.is_finite() && e > 0.0 => ((1600.0 - e) / 1600.0).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let timing_score =
            (dt_ratio - 1.0).max(0.0) + (self.wh_sum as f32) / 6.0 + excess_aoi / 25.0 + 0.5 * emc_p;

        // 2. Phase channel (inner rate tracking + outer guidance alignment)
        let dt_s = (dt_us * 1e-6).clamp(1e-4, 0.05);
        let mut excit = 0.0_f32;
        for i in 0..3 {
            excit += s.gyro_rad_s[i] * s.gyro_rad_s[i] + s.setpoint_rad_s[i] * s.setpoint_rad_s[i];
        }
        excit = sqrtf(excit);
        let mut phase_score = 0.0_f32;
        if self.has_prev_phase {
            for i in 0..3 {
                let dg = (s.gyro_rad_s[i] - self.prev_gyro[i]) / dt_s;
                let ds = (s.setpoint_rad_s[i] - self.prev_sp[i]) / dt_s;
                self.d_gyro_lpf[i] = 0.85 * self.d_gyro_lpf[i] + 0.15 * dg;
                self.d_sp_lpf[i] = 0.85 * self.d_sp_lpf[i] + 0.15 * ds;
            }
            if let Some(pid_sum) = s.applied_pid_sum {
                let mut dot = 0.0_f32;
                let mut nf = 0.0_f32;
                let mut na = 0.0_f32;
                for (i, &ps) in pid_sum.iter().enumerate() {
                    let fresh = self.cfg.pid_kp[i] * (s.setpoint_rad_s[i] - s.gyro_rad_s[i])
                        - self.cfg.pid_kd[i] * self.d_gyro_lpf[i]
                        + self.cfg.pid_kf[i] * self.d_sp_lpf[i];
                    dot += fresh * ps;
                    nf += fresh * fresh;
                    na += ps * ps;
                }
                if nf > 1e-6 && na > 1e-6 && excit > 1.0 {
                    let cos_sim = dot / sqrtf(nf * na);
                    if cos_sim < 0.0 {
                        phase_score += (-cos_sim) * 1.4;
                    }
                }
            }
        }
        self.prev_gyro = s.gyro_rad_s;
        self.prev_sp = s.setpoint_rad_s;
        self.has_prev_phase = true;

        if let (Some(cmd), Some(ideal)) = (s.outer_cmd_xy, s.outer_ideal_xy) {
            let nc = sqrtf(cmd[0] * cmd[0] + cmd[1] * cmd[1]);
            let ni = sqrtf(ideal[0] * ideal[0] + ideal[1] * ideal[1]);
            if nc > 0.25 && ni > 0.25 {
                let cos_o = (cmd[0] * ideal[0] + cmd[1] * ideal[1]) / (nc * ni);
                let rev = if cos_o < 0.0 { -cos_o } else { 0.0 };
                self.outer_rev_ema = 0.90 * self.outer_rev_ema + 0.10 * rev;
                phase_score += 2.2 * self.outer_rev_ema;
            }
        }

        // 3. WARP airborne-calibrated rigid-body residual (waits 600 airborne ticks like v1)
        let alpha_m = (dt_s / (0.020 + dt_s)).clamp(0.01, 0.95);
        let mut m_sum = 0.0_f32;
        for i in 0..4 {
            let u = s.motors_norm[i].clamp(0.0, 1.0);
            self.motor_filt[i] += alpha_m * (u - self.motor_filt[i]);
            m_sum += self.motor_filt[i];
        }
        let m_avg = 0.25 * m_sum;
        let mut plant_score = 0.0_f32;
        if self.warp_has_prev && m_avg > 0.16 {
            let t_br = self.motor_filt[0] * self.cfg.motor_max_thrust_n;
            let t_fr = self.motor_filt[1] * self.cfg.motor_max_thrust_n;
            let t_bl = self.motor_filt[2] * self.cfg.motor_max_thrust_n;
            let t_fl = self.motor_filt[3] * self.cfg.motor_max_thrust_n;
            let tau_x = self.cfg.lever_m * ((t_bl + t_fl) - (t_br + t_fr));
            let tau_y = self.cfg.lever_m * ((t_br + t_bl) - (t_fr + t_fl));
            let tau_z = 0.012 * ((t_br + t_fl) - (t_fr + t_bl));
            let ax = (s.gyro_rad_s[0] - self.warp_prev_gyro[0]) / dt_s;
            let ay = (s.gyro_rad_s[1] - self.warp_prev_gyro[1]) / dt_s;
            let az = (s.gyro_rad_s[2] - self.warp_prev_gyro[2]) / dt_s;
            let r0 = self.cfg.inertia_diag[0] * ax - tau_x;
            let r1 = self.cfg.inertia_diag[1] * ay - tau_y;
            let r2 = self.cfg.inertia_diag[2] * az - tau_z;
            let res_mag = sqrtf(r0 * r0 + r1 * r1 + r2 * r2) / (0.15 + 0.08 * excit);
            if self.warp_active_n < 600 {
                self.warp_active_n += 1;
                let d = res_mag - self.warp_base_mean;
                self.warp_base_mean += d / (self.warp_active_n as f32);
                let d2 = res_mag - self.warp_base_mean;
                self.warp_base_m2 += d * d2;
            } else {
                let var = (self.warp_base_m2 / 599.0).max(0.04);
                let z = (res_mag - self.warp_base_mean) / sqrtf(var);
                if z > 2.2 {
                    plant_score = ((z - 2.2) / 3.0).clamp(0.0, 8.0);
                }
            }
        }
        self.warp_prev_gyro = s.gyro_rad_s;
        self.warp_has_prev = true;

        // 4. Shiryaev-Roberts E-Detector (25 ms decorrelated blocks)
        let combined = timing_score + phase_score + plant_score;
        self.block_elapsed_us = self.block_elapsed_us.saturating_add(dt_us as u64);
        self.block_score_sum += combined.min(50.0);
        self.block_excit_sum += excit.min(40.0);
        self.block_samples = self.block_samples.saturating_add(1);

        if self.block_elapsed_us >= 25_000 && self.block_samples > 0 {
            let b_mean = self.block_score_sum / (self.block_samples as f32);
            let b_ex = self.block_excit_sum / (self.block_samples as f32);
            self.block_elapsed_us = 0;
            self.block_score_sum = 0.0;
            self.block_excit_sum = 0.0;
            self.block_samples = 0;

            if self.calib_n < 20 {
                self.calib_n += 1;
                if b_mean < 2.5 {
                    let d = b_mean - self.calib_mean;
                    self.calib_mean += d / (self.calib_n as f32);
                    let d2 = b_mean - self.calib_mean;
                    self.calib_m2 += d * d2;
                }
            } else {
                let var = (self.calib_m2 / 19.0).max(0.09);
                let sigma = sqrtf(var) * (1.0 + 0.08 * b_ex);
                let mu0 = self.calib_mean.max(0.32) + 0.04 * b_ex;
                let z = ((b_mean - mu0) / sigma).clamp(-3.0, 8.0);
                let e1 = expf(0.35 * z - 0.5 * 0.35 * 0.35);
                let e2 = expf(0.75 * z - 0.5 * 0.75 * 0.75);
                let e3 = expf(1.35 * z - 0.5 * 1.35 * 1.35);
                let e_val = ((e1 + e2 + e3) / 3.0).clamp(0.05, 500.0);
                self.sr_wealth = (e_val * (1.0 + self.sr_wealth)).min(1.0e9);
                if e_val < 0.75 {
                    self.clean_streak = self.clean_streak.saturating_add(1);
                    if self.clean_streak >= 20 {
                        self.sr_wealth *= 0.25;
                    }
                } else {
                    self.clean_streak = 0;
                }
                if self.sr_wealth >= self.cfg.arl_threshold_b {
                    self.alarm_active = true;
                } else if self.clean_streak >= 20 && self.sr_wealth < 0.25 * self.cfg.arl_threshold_b {
                    self.alarm_active = false;
                }
            }
        }

        // Gen0 intentionally lacks heartbeat silence monitoring (known limitation #2)
        let _unused_hb = s.heartbeat_gap_ms;
        let root_cause = if !self.alarm_active {
            if excit > 3.5 { RootCause::NominalDynamic } else { RootCause::Nominal }
        } else {
            let t_act = timing_score >= 0.75 || aoi_ms >= 25.0 || phase_score >= 0.75;
            let p_act = plant_score >= 0.90;
            match (t_act, p_act) {
                (true, true) => RootCause::CompoundFault,
                (true, false) => RootCause::TimingStaleDrift,
                (false, true) => RootCause::ActuatorPlantFault,
                (false, false) => {
                    if plant_score > timing_score {
                        RootCause::ActuatorPlantFault
                    } else {
                        RootCause::TimingStaleDrift
                    }
                }
            }
        };

        GuardVerdict {
            time_us: s.time_us,
            aoi_ms,
            sr_wealth: self.sr_wealth,
            timing_score,
            phase_score,
            plant_score,
            combined_score: combined,
            clock_skew_ppm: skew_ppm,
            root_cause,
            alarm: self.alarm_active,
        }
    }

    /// Upstream Elodin `fsw/mekf` baseline: drops skipped frames during drain-latest and
    /// propagates with hardcoded `cfg.mekf_dt_s` (reproducing the real upstream fixed-dt bug).
    pub fn step_mekf(&mut self, s: MekfSample) -> MekfOutput {
        let clk = self.mekf_skew.update(s.capture_us, s.rx_us);
        if s.is_skipped_preint {
            // Naive drain-to-latest discards intermediate gyro increments
            return MekfOutput {
                q_hat: self.q_hat,
                b_hat: self.b_hat,
                cov_packed6: [
                    self.p_diag[0],
                    0.0,
                    0.0,
                    self.p_diag[1],
                    0.0,
                    self.p_diag[2],
                ],
                aoi_ms: clk.true_aoi_ms,
                preint_count: self.mekf_preint_count,
            };
        }

        let dt = self.cfg.mekf_dt_s.clamp(1e-4, 0.05);
        let omega = [
            s.gyro_rad_s[0] - self.b_hat[0],
            s.gyro_rad_s[1] - self.b_hat[1],
            s.gyro_rad_s[2] - self.b_hat[2],
        ];
        self.q_hat = quat_propagate(self.q_hat, omega, dt);
        let q_proc = self.cfg.mekf_gyro_sigma * self.cfg.mekf_gyro_sigma * dt;
        let q_bias = self.cfg.mekf_bias_sigma * self.cfg.mekf_bias_sigma * dt;
        for i in 0..3 {
            self.p_diag[i] = (self.p_diag[i] + q_proc).clamp(1e-6, 4.0);
            self.b_diag[i] = (self.b_diag[i] + q_bias).clamp(1e-7, 1.0);
        }

        // Fixed-weight accelerometer gravity update (no high-g gating)
        let anorm = sqrtf(
            s.accel_mps2[0] * s.accel_mps2[0]
                + s.accel_mps2[1] * s.accel_mps2[1]
                + s.accel_mps2[2] * s.accel_mps2[2],
        );
        if anorm > 1e-3 {
            let a_meas = [
                s.accel_mps2[0] / anorm,
                s.accel_mps2[1] / anorm,
                s.accel_mps2[2] / anorm,
            ];
            let g_pred = quat_rotate_inv(self.q_hat, [0.0, 0.0, 1.0]);
            let err = cross3(a_meas, g_pred);
            let r_acc = self.cfg.mekf_accel_sigma * self.cfg.mekf_accel_sigma;
            let mut dtheta = [0.0_f32; 3];
            for i in 0..3 {
                let k = self.p_diag[i] / (self.p_diag[i] + r_acc);
                dtheta[i] = k * err[i];
                self.p_diag[i] = ((1.0 - k) * self.p_diag[i]).max(1e-6);
            }
            self.q_hat = quat_integrate_body(self.q_hat, dtheta);
        }

        MekfOutput {
            q_hat: self.q_hat,
            b_hat: self.b_hat,
            cov_packed6: [
                self.p_diag[0],
                0.0,
                0.0,
                self.p_diag[1],
                0.0,
                self.p_diag[2],
            ],
            aoi_ms: clk.true_aoi_ms,
            preint_count: 0,
        }
    }

    /// `aleph-margin v1.0.0` static 3-parameter Budget-CBLF recovery law.
    pub fn step_recovery(&self, inp: RecoveryInput) -> RecoveryCmd {
        if !inp.engage {
            return RecoveryCmd {
                engaged: false,
                accel_xy: inp.nominal_accel_xy,
                lift_margin: 1.0,
                barrier_value: inp.corridor_half_width_m - inp.pos_err_xy[1].abs(),
            };
        }
        let age_s = (inp.aoi_ms * 1e-3).clamp(0.0, 2.0);
        let atten = expf(-2.2 * age_s).clamp(0.25, 1.0);
        let mut ax = inp.nominal_accel_xy[0];
        let lead = 0.95 * 6.0 * (inp.vel_xy[1] * age_s);
        let mut ay = inp.nominal_accel_xy[1] * atten - 3.6 * inp.vel_xy[1] - lead;
        let g = inp.gravity_mps2.max(1.0);
        let a_max = g * tanf(crate::types::clamp_f32(inp.max_tilt_rad, 0.1, 0.58));
        ay = crate::types::clamp_f32(ay, -a_max, a_max);
        let ax_rem = sqrtf((a_max * a_max - ay * ay).max(0.0));
        ax = crate::types::clamp_f32(ax, -ax_rem, ax_rem);
        let mag = sqrtf(ax * ax + ay * ay);
        RecoveryCmd {
            engaged: true,
            accel_xy: [ax, ay],
            lift_margin: g / sqrtf(g * g + mag * mag),
            barrier_value: inp.corridor_half_width_m - inp.pos_err_xy[1].abs(),
        }
    }
}

pub fn quat_normalize(q: [f32; 4]) -> [f32; 4] {
    let n = sqrtf(q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]);
    if n > 1e-7 && n.is_finite() {
        [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

pub fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

pub fn quat_propagate(q: [f32; 4], omega: [f32; 3], dt: f32) -> [f32; 4] {
    let wn = sqrtf(omega[0] * omega[0] + omega[1] * omega[1] + omega[2] * omega[2]);
    if wn < 1e-6 || !wn.is_finite() {
        return quat_normalize(q);
    }
    let half = 0.5 * wn * dt;
    let s = sinf(half) / wn;
    let dq = [omega[0] * s, omega[1] * s, omega[2] * s, cosf(half)];
    quat_normalize(quat_mul(q, dq))
}

pub fn quat_integrate_body(q: [f32; 4], dtheta: [f32; 3]) -> [f32; 4] {
    let dq = [0.5 * dtheta[0], 0.5 * dtheta[1], 0.5 * dtheta[2], 1.0];
    quat_normalize(quat_mul(q, dq))
}

pub fn quat_rotate_inv(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    // Rotate world vector v into body frame via q^{-1} * v * q
    let q_inv = [-q[0], -q[1], -q[2], q[3]];
    let vq = [v[0], v[1], v[2], 0.0];
    let t = quat_mul(quat_mul(q_inv, vq), q);
    [t[0], t[1], t[2]]
}

pub fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
