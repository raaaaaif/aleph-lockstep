//! Immutable Ring-0 TCB types and wrapper for the Sim-to-Real Execution & Residual Dynamics Twin.
//!
//! Runs identically on `thumbv7em-none-eabihf` (STM32H747), `aarch64-unknown-linux-gnu` (Orin NX),
//! native `arm64`, and `wasm32-unknown-unknown` with deterministic 64-bit FNV-1a parity hashing.

use crate::twin_evolved::EvolvedRealityTwin;

pub const MAX_TWIN_STRUCT_BYTES: usize = 2048;
const _: () = assert!(core::mem::size_of::<EvolvedRealityTwin>() <= MAX_TWIN_STRUCT_BYTES);

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct TwinStepInput {
    /// Simulation tick index.
    pub tick: u64,
    /// Nominal step period in seconds (e.g. 1/8000 or real log dt).
    pub dt_s: f32,
    /// Measured real/commanded stick setpoint in deg/s [roll, pitch, yaw].
    pub setpoint_dps: [f32; 3],
    /// Normalized throttle command [0.0, 1.0].
    pub throttle: f32,
    /// Normalized 4-motor command [0.0, 1.0].
    pub motors: [f32; 4],
    /// Previous gyro rate estimate in deg/s [roll, pitch, yaw].
    pub prev_gyro_dps: [f32; 3],
    /// Battery cell voltage proxy in volts (e.g. 15.2 V nominal 4S; 0.0 if unknown).
    pub vbat_v: f32,
    /// Measured/emulated loop timing jitter excess in microseconds.
    pub jitter_us: f32,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct TwinStepOutput {
    /// Predicted body angular rate in deg/s [roll, pitch, yaw].
    pub pred_gyro_dps: [f32; 3],
    /// Predicted effective actuator + transport phase lag in milliseconds.
    pub pred_phase_lag_ms: f32,
    /// Predicted loop-period jitter contribution in microseconds (for C2Flight execution-delay coupling).
    pub pred_exec_delay_us: f32,
    /// Predicted aerodynamic/propwash torque residual norm (deg/s^2 scaled).
    pub residual_torque_norm: f32,
}

/// Immutable TCB wrapper enforcing physical bounds, finiteness, and deterministic FNV-1a parity.
#[derive(Debug, Clone, Copy)]
pub struct TcbTwinWrapper {
    inner: EvolvedRealityTwin,
    trace_hash: u64,
    ticks: u64,
}

impl TcbTwinWrapper {
    pub fn new() -> Self {
        Self {
            inner: EvolvedRealityTwin::new(),
            trace_hash: 0xcbf2_9ce4_8422_2325,
            ticks: 0,
        }
    }

    pub const fn genome_tag() -> &'static str {
        EvolvedRealityTwin::GENOME_TAG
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
    fn mix(&mut self, v: u64) {
        self.trace_hash ^= v;
        self.trace_hash = self.trace_hash.wrapping_mul(0x0000_0100_0000_01b3);
    }

    pub fn step(&mut self, inp: TwinStepInput) -> TwinStepOutput {
        let dt = if inp.dt_s.is_finite() {
            inp.dt_s.clamp(1.0e-5, 0.05)
        } else {
            1.25e-4
        };
        let sanitized = TwinStepInput {
            tick: inp.tick,
            dt_s: dt,
            setpoint_dps: [
                clamp_finite(inp.setpoint_dps[0], -2500.0, 2500.0),
                clamp_finite(inp.setpoint_dps[1], -2500.0, 2500.0),
                clamp_finite(inp.setpoint_dps[2], -2500.0, 2500.0),
            ],
            throttle: clamp_finite(inp.throttle, 0.0, 1.0),
            motors: [
                clamp_finite(inp.motors[0], 0.0, 1.0),
                clamp_finite(inp.motors[1], 0.0, 1.0),
                clamp_finite(inp.motors[2], 0.0, 1.0),
                clamp_finite(inp.motors[3], 0.0, 1.0),
            ],
            prev_gyro_dps: [
                clamp_finite(inp.prev_gyro_dps[0], -2500.0, 2500.0),
                clamp_finite(inp.prev_gyro_dps[1], -2500.0, 2500.0),
                clamp_finite(inp.prev_gyro_dps[2], -2500.0, 2500.0),
            ],
            vbat_v: clamp_finite(inp.vbat_v, 0.0, 30.0),
            jitter_us: clamp_finite(inp.jitter_us, 0.0, 50_000.0),
        };

        let mut out = self.inner.step(sanitized);
        for g in &mut out.pred_gyro_dps {
            *g = clamp_finite(*g, -2500.0, 2500.0);
        }
        out.pred_phase_lag_ms = clamp_finite(out.pred_phase_lag_ms, 0.0, 80.0);
        out.pred_exec_delay_us = clamp_finite(out.pred_exec_delay_us, 0.0, 2000.0);
        out.residual_torque_norm = clamp_finite(out.residual_torque_norm, 0.0, 50_000.0);

        self.ticks = self.ticks.saturating_add(1);
        self.mix(inp.tick);
        self.mix(((out.pred_gyro_dps[0] * 100.0) as i64) as u64);
        self.mix(((out.pred_gyro_dps[1] * 100.0) as i64) as u64);
        self.mix(((out.pred_gyro_dps[2] * 100.0) as i64) as u64);
        self.mix(((out.pred_phase_lag_ms * 1000.0) as i64) as u64);
        self.mix(((out.pred_exec_delay_us * 100.0) as i64) as u64);
        out
    }

    /// Canonical 2,000-tick cross-silicon deterministic parity vector (`ARM64 == Cortex-M7 == WASM32`).
    pub fn canonical_selftest_digest() -> u64 {
        let mut w = Self::new();
        let mut prev = [0.0f32; 3];
        let mut tick = 0u64;
        while tick < 2000 {
            let phase = (tick as f32) * 0.015;
            let sp = [
                320.0 * libm::sinf(phase),
                -210.0 * libm::cosf(phase * 0.7),
                120.0 * libm::sinf(phase * 0.35),
            ];
            let thr = 0.38 + 0.18 * libm::sinf(phase * 0.25);
            let m0 = (thr + 0.05 * libm::sinf(phase)).clamp(0.05, 0.95);
            let m1 = (thr - 0.04 * libm::cosf(phase)).clamp(0.05, 0.95);
            let m2 = (thr + 0.04 * libm::cosf(phase)).clamp(0.05, 0.95);
            let m3 = (thr - 0.05 * libm::sinf(phase)).clamp(0.05, 0.95);
            let jitter = if tick.is_multiple_of(97) { 42.0 } else { 2.5 };
            let out = w.step(TwinStepInput {
                tick,
                dt_s: 0.0005,
                setpoint_dps: sp,
                throttle: thr,
                motors: [m0, m1, m2, m3],
                prev_gyro_dps: prev,
                vbat_v: 15.2 - 0.0004 * (tick as f32),
                jitter_us: jitter,
            });
            prev = out.pred_gyro_dps;
            tick += 1;
        }
        w.trace_hash()
    }
}

impl Default for TcbTwinWrapper {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
pub fn clamp_finite(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_finite() {
        x.clamp(lo, hi)
    } else {
        0.0
    }
}
