//! Frozen `gen_000` baseline matching stock `betaflight-sitl` dynamics (`sim.py`, `config.py`):
//! ideal uniform loop period, first-order 20 ms motor lag, zero transport/filter phase delay,
//! and zero aerodynamic propwash or battery-sag coupling.

use crate::twin_types::{TwinStepInput, TwinStepOutput};

#[derive(Debug, Clone, Copy)]
pub struct BaselineRealityTwin {
    gyro_state: [f32; 3],
}

impl BaselineRealityTwin {
    pub const GENOME_TAG: &'static str = "twin_gen0_stock_sitl";

    pub fn new() -> Self {
        Self {
            gyro_state: [0.0; 3],
        }
    }

    pub fn step(&mut self, inp: TwinStepInput) -> TwinStepOutput {
        // Stock betaflight-sitl uses ideal first-order motor tau=0.020s with no transport delay,
        // no propwash/cross-axis torque coupling, and zero execution-delay jitter model.
        let tau = 0.020_f32;
        let alpha = inp.dt_s / (inp.dt_s + tau);
        let mut pred = [0.0_f32; 3];
        let mut i = 0;
        while i < 3 {
            let next = inp.prev_gyro_dps[i] + alpha * (inp.setpoint_dps[i] - inp.prev_gyro_dps[i]);
            self.gyro_state[i] = next;
            pred[i] = next;
            i += 1;
        }
        TwinStepOutput {
            pred_gyro_dps: pred,
            pred_phase_lag_ms: 0.0,
            pred_exec_delay_us: 0.0,
            residual_torque_norm: 0.0,
        }
    }
}

impl Default for BaselineRealityTwin {
    fn default() -> Self {
        Self::new()
    }
}
