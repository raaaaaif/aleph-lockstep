//! MUTABLE REALITY TWIN GENOME (`twin_evolved.rs`) — Reset Cold to `twin_gen0_stock_sitl`.

use crate::twin_types::{TwinStepInput, TwinStepOutput};

#[derive(Debug, Clone, Copy)]
pub struct EvolvedRealityTwin {
    gyro_state: [f32; 3],
    rate_state: [f32; 3],
    previous_setpoint: [f32; 3],
    initialized: bool,
}

impl EvolvedRealityTwin {
    pub const GENOME_TAG: &'static str = "twin_gen0_stock_sitl";

    pub fn new() -> Self {
        Self {
            gyro_state: [0.0; 3],
            rate_state: [0.0; 3],
            previous_setpoint: [0.0; 3],
            initialized: false,
        }
    }

    fn finite_or(value: f32, fallback: f32) -> f32 {
        if value.is_finite() {
            value
        } else {
            fallback
        }
    }

    pub fn step(&mut self, inp: TwinStepInput) -> TwinStepOutput {
        let raw_dt = Self::finite_or(inp.dt_s, 0.001);
        let dt = if raw_dt > 0.0 {
            raw_dt.clamp(0.0001, 0.01)
        } else {
            0.001
        };

        let mut pred = [0.0_f32; 3];
        let mut i = 0;
        while i < 3 {
            let measured = Self::finite_or(inp.prev_gyro_dps[i], 0.0).clamp(-4000.0, 4000.0);
            let command = Self::finite_or(inp.setpoint_dps[i], 0.0).clamp(-4000.0, 4000.0);

            let previous_command = if self.initialized {
                self.previous_setpoint[i]
            } else {
                command
            };
            let delayed_command = previous_command;
            let command_rate = ((command - previous_command) / dt).clamp(-30000.0, 30000.0);

            let natural_frequency = if i == 2 { 105.0 } else { 180.0 };
            let damping = 0.82;
            let velocity = self.rate_state[i].clamp(-100000.0, 100000.0);
            let acceleration = (natural_frequency
                * natural_frequency
                * (delayed_command - measured)
                + 2.0 * damping * natural_frequency * (command_rate - velocity))
                .clamp(-2_000_000.0, 2_000_000.0);

            let next_velocity = (velocity + acceleration * dt).clamp(-100000.0, 100000.0);
            let next = (measured + next_velocity * dt).clamp(-4000.0, 4000.0);

            self.rate_state[i] = next_velocity;
            self.gyro_state[i] = next;
            self.previous_setpoint[i] = command;
            pred[i] = next;
            i += 1;
        }
        self.initialized = true;

        TwinStepOutput {
            pred_gyro_dps: pred,
            pred_phase_lag_ms: dt * 1000.0,
            pred_exec_delay_us: 0.0,
            residual_torque_norm: 0.0,
        }
    }
}

impl Default for EvolvedRealityTwin {
    fn default() -> Self {
        Self::new()
    }
}
