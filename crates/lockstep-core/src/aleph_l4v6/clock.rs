//! Immutable dual-clock lower-envelope skew filter (STM32H747 DWT vs Orin CLOCK_MONOTONIC).
//! Separates steady crystal skew (+-100 ppm) from true queuing AoI without NTP/PTP lock.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockEstimate {
    pub true_aoi_ms: f32,
    pub skew_ppm: f32,
    pub clock_anomaly: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ClockSkewFilter {
    initialized: bool,
    last_tx_us: u64,
    last_rx_us: u64,
    origin_tx_us: u64,
    base_offset_us: f64,
    epoch_min_offset_us: f64,
    epoch_min_tx_s: f64,
    epoch_count: u32,
    epoch_len: u32,
    prev_env_offset_us: f64,
    prev_env_tx_s: f64,
    has_prev_env: bool,
    skew_ppm: f64,
    floor_offset_us: f64,
    floor_tx_s: f64,
}

impl ClockSkewFilter {
    pub const fn new(epoch_len: u32) -> Self {
        let len = if epoch_len < 8 { 8 } else { epoch_len };
        Self {
            initialized: false,
            last_tx_us: 0,
            last_rx_us: 0,
            origin_tx_us: 0,
            base_offset_us: 0.0,
            epoch_min_offset_us: f64::MAX,
            epoch_min_tx_s: 0.0,
            epoch_count: 0,
            epoch_len: len,
            prev_env_offset_us: 0.0,
            prev_env_tx_s: 0.0,
            has_prev_env: false,
            skew_ppm: 0.0,
            floor_offset_us: 0.0,
            floor_tx_s: 0.0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new(self.epoch_len);
    }

    pub fn update(&mut self, tx_us: u64, rx_us: u64) -> ClockEstimate {
        if !self.initialized {
            self.initialized = true;
            self.last_tx_us = tx_us;
            self.last_rx_us = rx_us;
            self.origin_tx_us = tx_us;
            self.base_offset_us = (rx_us as i128 - tx_us as i128) as f64;
            self.floor_offset_us = 0.0;
            self.floor_tx_s = 0.0;
            self.epoch_min_offset_us = 0.0;
            self.epoch_min_tx_s = 0.0;
            self.epoch_count = 1;
            return ClockEstimate {
                true_aoi_ms: 0.0,
                skew_ppm: 0.0,
                clock_anomaly: false,
            };
        }

        let jump = tx_us.abs_diff(self.last_tx_us) > 60_000_000
            || rx_us.abs_diff(self.last_rx_us) > 60_000_000;
        if jump {
            self.reset();
            let mut est = self.update(tx_us, rx_us);
            est.clock_anomaly = true;
            return est;
        }

        let out_of_order = tx_us < self.last_tx_us || rx_us < self.last_rx_us;
        if tx_us > self.last_tx_us {
            self.last_tx_us = tx_us;
        }
        if rx_us > self.last_rx_us {
            self.last_rx_us = rx_us;
        }

        let t_s = (tx_us as i128 - self.origin_tx_us as i128) as f64 * 1e-6;
        let rel_offset_us = (rx_us as i128 - tx_us as i128) as f64 - self.base_offset_us;
        let predicted_floor = self.floor_offset_us + self.skew_ppm * (t_s - self.floor_tx_s);

        if !out_of_order && rel_offset_us < predicted_floor {
            self.floor_offset_us = rel_offset_us;
            self.floor_tx_s = t_s;
        }
        if !out_of_order {
            if rel_offset_us < self.epoch_min_offset_us {
                self.epoch_min_offset_us = rel_offset_us;
                self.epoch_min_tx_s = t_s;
            }
            self.epoch_count = self.epoch_count.saturating_add(1);
        }

        if self.epoch_count >= self.epoch_len {
            let env_off = self.epoch_min_offset_us;
            let env_t = self.epoch_min_tx_s;
            if self.has_prev_env {
                let dt = env_t - self.prev_env_tx_s;
                if dt > 0.05 {
                    let inst_ppm = (env_off - self.prev_env_offset_us) / dt;
                    if inst_ppm.abs() <= 250.0 {
                        self.skew_ppm = 0.80 * self.skew_ppm + 0.20 * inst_ppm;
                        self.floor_offset_us = env_off;
                        self.floor_tx_s = env_t;
                    }
                }
            } else {
                self.floor_offset_us = env_off;
                self.floor_tx_s = env_t;
            }
            let pred_env = self.floor_offset_us + self.skew_ppm * (env_t - self.floor_tx_s);
            if (env_off - pred_env).abs() < 2000.0 || !self.has_prev_env {
                self.prev_env_offset_us = env_off;
                self.prev_env_tx_s = env_t;
                self.has_prev_env = true;
            }
            self.epoch_min_offset_us = f64::MAX;
            self.epoch_count = 0;
        }

        let floor_now = self.floor_offset_us + self.skew_ppm * (t_s - self.floor_tx_s);
        let queue_us = (rel_offset_us - floor_now).max(0.0);
        ClockEstimate {
            true_aoi_ms: (queue_us * 1e-3) as f32,
            skew_ppm: self.skew_ppm as f32,
            clock_anomaly: out_of_order,
        }
    }
}
