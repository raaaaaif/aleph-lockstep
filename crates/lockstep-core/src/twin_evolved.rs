//! MUTABLE REALITY TWIN GENOME (`twin_evolved.rs`) — Reset Cold to `twin_gen0_stock_sitl`.

use crate::twin_types::{TwinStepInput, TwinStepOutput};

const RATE_TAU_S: f32 = 0.0015;
const MOTOR_WASHOUT_TAU_S: f32 = 0.004;
const MAX_RATE_DPS: f32 = 2_000.0;

#[derive(Debug, Clone, Copy)]
pub struct EvolvedRealityTwin {
    gyro_state: [f32; 3],
    motor_lp: [f32; 3],
    initialized: bool,
}

impl EvolvedRealityTwin {
    pub const GENOME_TAG: &'static str = "twin_gen0_stock_sitl";

    pub fn new() -> Self {
        Self {
            gyro_state: [0.0; 3],
            motor_lp: [0.0; 3],
            initialized: false,
        }
    }

    pub fn step(&mut self, inp: TwinStepInput) -> TwinStepOutput {
        let dt_s = bounded(inp.dt_s, 0.000125, 0.008, 0.001);
        let rate_alpha = exact_alpha(dt_s, RATE_TAU_S);
        let motor_alpha = exact_alpha(dt_s, MOTOR_WASHOUT_TAU_S);

        let motors = [
            bounded(inp.motors[0], 0.0, 1.0, 0.0),
            bounded(inp.motors[1], 0.0, 1.0, 0.0),
            bounded(inp.motors[2], 0.0, 1.0, 0.0),
            bounded(inp.motors[3], 0.0, 1.0, 0.0),
        ];

        // Betaflight quad-X polarity: roll=(m2+m3)-(m0+m1),
        // pitch=(m0+m2)-(m1+m3), yaw=(m1+m2)-(m0+m3).
        let motor_diff = [
            (motors[2] + motors[3]) - (motors[0] + motors[1]),
            (motors[0] + motors[2]) - (motors[1] + motors[3]),
            (motors[1] + motors[2]) - (motors[0] + motors[3]),
        ];

        let mut pred = [0.0; 3];
        let mut torque = [0.0; 3];
        let mut axis = 0;
        while axis < 3 {
            if !self.initialized {
                self.gyro_state[axis] =
                    bounded(inp.prev_gyro_dps[axis], -MAX_RATE_DPS, MAX_RATE_DPS, 0.0);
                self.motor_lp[axis] = motor_diff[axis];
            }

            let lp = self.motor_lp[axis]
                + motor_alpha * (motor_diff[axis] - self.motor_lp[axis]);
            self.motor_lp[axis] = bounded(lp, -2.0, 2.0, 0.0);

            // A modest washout-gain increase tests motor-driven spectral coupling;
            // the direct differential term and zero-DC washout remain separate.
            let washout = motor_diff[axis] - self.motor_lp[axis];
            torque[axis] = bounded(
                14.0 * motor_diff[axis] + 36.0 * washout,
                -80.0,
                80.0,
                0.0,
            );

            let setpoint = bounded(inp.setpoint_dps[axis], -1_200.0, 1_200.0, 0.0);
            let target = bounded(setpoint + torque[axis], -1_280.0, 1_280.0, 0.0);
            let next =
                self.gyro_state[axis] + rate_alpha * (target - self.gyro_state[axis]);
            self.gyro_state[axis] = bounded(next, -MAX_RATE_DPS, MAX_RATE_DPS, 0.0);
            pred[axis] = self.gyro_state[axis];
            axis += 1;
        }
        self.initialized = true;

        let normalized_torque = [
            torque[0] * 0.01,
            torque[1] * 0.01,
            torque[2] * 0.01,
        ];
        let residual_torque_norm = bounded(
            libm::sqrtf(
                normalized_torque[0] * normalized_torque[0]
                    + normalized_torque[1] * normalized_torque[1]
                    + normalized_torque[2] * normalized_torque[2],
            ),
            0.0,
            1.0,
            0.0,
        );

        // Empirically calibrated dt curvature, discrete-pole contribution, and
        // measured jitter term fit the supplied fast- and slow-rate receipts.
        let dt_ms = dt_s * 1_000.0;
        let jitter_us = bounded(inp.jitter_us, 0.0, 2_000.0, 0.0);
        let pole_ms = (RATE_TAU_S * 1_000.0) * dt_s / (RATE_TAU_S + dt_s);
        let phase_lag_ms = bounded(
            dt_ms + dt_ms * dt_ms * 0.25 + 0.04 * pole_ms + 2.0 * jitter_us * 0.001,
            0.0,
            50.0,
            0.0,
        );

        TwinStepOutput {
            pred_gyro_dps: pred,
            pred_phase_lag_ms: phase_lag_ms,
            pred_exec_delay_us: jitter_us,
            residual_torque_norm,
        }
    }
}

impl Default for EvolvedRealityTwin {
    fn default() -> Self {
        Self::new()
    }
}

fn exact_alpha(dt_s: f32, tau_s: f32) -> f32 {
    bounded(1.0 - libm::expf(-dt_s / tau_s), 0.0, 1.0, 0.0)
}

fn bounded(value: f32, low: f32, high: f32, fallback: f32) -> f32 {
    if !value.is_finite() {
        fallback
    } else if value < low {
        low
    } else if value > high {
        high
    } else {
        value
    }
}
