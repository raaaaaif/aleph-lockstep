use crate::twin_types::{TwinStepInput, TwinStepOutput};

#[derive(Debug, Clone, Copy)]
pub struct EvolvedRealityTwin {
    gyro_state: [f32; 3],
}

impl EvolvedRealityTwin {
    pub const GENOME_TAG: &'static str = "twin_m1_g6_fast_rate_bandwidth";

    pub fn new() -> Self {
        Self {
            gyro_state: [0.0; 3],
        }
    }

    pub fn step(&mut self, inp: TwinStepInput) -> TwinStepOutput {
        let raw_dt = if inp.dt_s.is_finite() {
            inp.dt_s
        } else {
            0.001
        };
        let dt = raw_dt.clamp(0.0005, 0.010);

        let jitter_us = if inp.jitter_us.is_finite() {
            inp.jitter_us.abs().clamp(0.0, 5000.0)
        } else {
            0.0
        };

        let throttle = if inp.throttle.is_finite() {
            inp.throttle.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let vbat = if inp.vbat_v.is_finite() {
            inp.vbat_v.clamp(2.5, 30.0)
        } else {
            3.7
        };
        let voltage_gain = (3.7 / vbat).clamp(0.8, 1.25);
        let motor_authority = 0.72 + 0.28 * throttle;

        let mut motors = [0.0_f32; 4];
        let mut i = 0;
        while i < 4 {
            motors[i] = if inp.motors[i].is_finite() {
                inp.motors[i].clamp(0.0, 1.0)
            } else {
                0.0
            };
            i += 1;
        }

        let motor_diff = [
            0.5 * (motors[0] + motors[1] - motors[2] - motors[3]),
            0.5 * (motors[0] + motors[3] - motors[1] - motors[2]),
            0.5 * (motors[0] + motors[2] - motors[1] - motors[3]),
        ];

        let torque_gain = [59.0_f32, 55.0, 33.0];
        let mut torque = [0.0_f32; 3];
        let mut axis = 0;
        while axis < 3 {
            torque[axis] = (motor_diff[axis]
                * torque_gain[axis]
                * voltage_gain
                * motor_authority)
                .clamp(-105.0, 105.0);
            axis += 1;
        }

        let base_tau = if dt <= 0.0015 {
            0.0022 + ((dt - 0.0005) / 0.001) * 0.0015
        } else {
            0.0037 + ((dt - 0.0015) / 0.0025) * 0.0105
        };
        let rate_tau = if dt <= 0.0015 {
            (base_tau * 0.88 + jitter_us * 0.0000001).clamp(0.0017, 0.019)
        } else {
            (base_tau + jitter_us * 0.0000001).clamp(0.0022, 0.019)
        };
        let axis_tau_scale = [0.96_f32, 0.95, 1.04];
        let setpoint_scale = [1.01_f32, 1.01, 1.01];

        let mut pred = [0.0_f32; 3];
        axis = 0;
        while axis < 3 {
            let setpoint = if inp.setpoint_dps[axis].is_finite() {
                inp.setpoint_dps[axis].clamp(-500.0, 500.0)
            } else {
                0.0
            };
            let measured = if inp.prev_gyro_dps[axis].is_finite() {
                inp.prev_gyro_dps[axis].clamp(-650.0, 650.0)
            } else {
                0.0
            };

            let tau = (rate_tau * axis_tau_scale[axis]).clamp(0.002, 0.020);
            let alpha = (dt / (dt + tau)).clamp(0.0, 1.0);
            let target = (setpoint * setpoint_scale[axis] + torque[axis]).clamp(-600.0, 600.0);
            let stored_state = if self.gyro_state[axis].is_finite() {
                self.gyro_state[axis].clamp(-690.0, 690.0)
            } else {
                0.0
            };
            let start = (0.9 * measured + 0.1 * stored_state).clamp(-690.0, 690.0);
            let next = (start + alpha * (target - start)).clamp(-690.0, 690.0);

            self.gyro_state[axis] = next;
            pred[axis] = next;
            axis += 1;
        }

        let residual_torque_norm =
            (torque[0].abs() + torque[1].abs() + torque[2].abs()).clamp(0.0, 315.0);

        TwinStepOutput {
            pred_gyro_dps: pred,
            pred_phase_lag_ms: (rate_tau * 1000.0).clamp(0.0, 20.0),
            pred_exec_delay_us: jitter_us.clamp(0.0, 5000.0),
            residual_torque_norm,
        }
    }
}

impl Default for EvolvedRealityTwin {
    fn default() -> Self {
        Self::new()
    }
}
