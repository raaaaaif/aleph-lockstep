//! Immutable TCB data types shared across STM32H747 Cortex-M7, Jetson Orin NX,
//! Betaflight 8 kHz lockstep SITL, real `.bbl` logs, and UZH-FPV replay.

/// Zero-panic float clamp safe for bare-metal Cortex-M7 (`f32::clamp` inserts a runtime
/// `min <= max` panic check when bounds are non-constant).
#[inline]
pub fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if !x.is_finite() {
        return lo;
    }
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

/// Root-cause fault classification emitted every tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RootCause {
    Nominal = 0,
    NominalDynamic = 1,
    TimingStaleDrift = 2,
    ActuatorPlantFault = 3,
    CompoundFault = 4,
    HeartbeatSilence = 5,
    InvalidInput = 6,
}

impl RootCause {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nominal => "NOMINAL",
            Self::NominalDynamic => "NOMINAL_DYNAMIC",
            Self::TimingStaleDrift => "TIMING_STALE_DRIFT",
            Self::ActuatorPlantFault => "ACTUATOR_PLANT_FAULT",
            Self::CompoundFault => "COMPOUND_FAULT",
            Self::HeartbeatSilence => "HEARTBEAT_SILENCE",
            Self::InvalidInput => "INVALID_INPUT",
        }
    }
}

/// Static configuration passed once at kernel initialization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KernelConfig {
    pub sample_hz: f32,
    pub nominal_aoi_ms: f32,
    pub arl_threshold_b: f32,
    pub pid_kp: [f32; 3],
    pub pid_kd: [f32; 3],
    pub pid_kf: [f32; 3],
    pub inertia_diag: [f32; 3],
    pub motor_max_thrust_n: f32,
    pub lever_m: f32,
    pub mekf_dt_s: f32,
    pub mekf_gyro_sigma: f32,
    pub mekf_bias_sigma: f32,
    pub mekf_accel_sigma: f32,
    pub mekf_mag_sigma: f32,
    pub max_tilt_rad: f32,
}

impl Default for KernelConfig {
    fn default() -> Self {
        Self {
            sample_hz: 1000.0,
            nominal_aoi_ms: 6.0,
            arl_threshold_b: 250.0,
            pid_kp: [0.0045, 0.0047, 0.0045],
            pid_kd: [0.00018, 0.00020, 0.00000],
            pid_kf: [0.00035, 0.00038, 0.00025],
            inertia_diag: [0.0025, 0.0025, 0.0040],
            motor_max_thrust_n: 15.0,
            lever_m: 0.12 * 0.707_106_77,
            mekf_dt_s: 1.0 / 770.0,
            mekf_gyro_sigma: 0.015,
            mekf_bias_sigma: 0.001,
            mekf_accel_sigma: 0.25,
            mekf_mag_sigma: 0.35,
            max_tilt_rad: 0.52, // ~29.8 deg (strictly below TruthCourseReferee 35 deg limit)
        }
    }
}

/// Single-tick telemetry sample for runtime staleness/hardware fault detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuardSample {
    pub time_us: u64,
    pub capture_time_us: Option<u64>,
    pub gyro_rad_s: [f32; 3],
    pub setpoint_rad_s: [f32; 3],
    pub motors_norm: [f32; 4],
    pub applied_pid_sum: Option<[f32; 3]>,
    pub outer_cmd_xy: Option<[f32; 2]>,
    pub outer_ideal_xy: Option<[f32; 2]>,
    pub emc_mhz: Option<f32>,
    pub heartbeat_gap_ms: f32,
}

/// Detector verdict emitted every tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuardVerdict {
    pub time_us: u64,
    pub aoi_ms: f32,
    pub sr_wealth: f32,
    pub timing_score: f32,
    pub phase_score: f32,
    pub plant_score: f32,
    pub combined_score: f32,
    pub clock_skew_ppm: f32,
    pub root_cause: RootCause,
    pub alarm: bool,
}

/// Input packet for Aleph `fsw/mekf` attitude estimation across variable-dt stalls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MekfSample {
    /// Source MCU capture timestamp in microseconds.
    pub capture_us: u64,
    /// Orin receive timestamp in microseconds.
    pub rx_us: u64,
    /// Body angular velocity [wx, wy, wz] in rad/s.
    pub gyro_rad_s: [f32; 3],
    /// Body accelerometer [ax, ay, az] in m/s^2 (or normalized).
    pub accel_mps2: [f32; 3],
    /// Optional magnetometer [mx, my, mz] (None when BMM350 drops out).
    pub mag_body: Option<[f32; 3]>,
    /// True if this frame is a skipped/queued intermediate sample being pre-integrated.
    pub is_skipped_preint: bool,
}

/// Attitude + covariance output compatible with Elodin `aleph.q_hat` and `@ui.kernel` ellipsoid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MekfOutput {
    /// Unit quaternion [x, y, z, w].
    pub q_hat: [f32; 4],
    /// Estimated gyro bias [bx, by, bz] (rad/s).
    pub b_hat: [f32; 3],
    /// Packed symmetric positive-definite 3x3 attitude error covariance [p00, p10, p20, p11, p21, p22].
    pub cov_packed6: [f32; 6],
    /// Effective source AoI in milliseconds after draining/pre-integration.
    pub aoi_ms: f32,
    /// Count of skipped frames pre-integrated into this state.
    pub preint_count: u32,
}

/// Input state for threshold-switched compound-fault recovery control.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecoveryInput {
    pub engage: bool,
    pub root_cause: RootCause,
    pub aoi_ms: f32,
    pub sr_wealth: f32,
    pub plant_score: f32,
    pub pos_err_xy: [f32; 2],
    pub vel_xy: [f32; 2],
    pub nominal_accel_xy: [f32; 2],
    pub corridor_half_width_m: f32,
    pub gravity_mps2: f32,
    pub max_tilt_rad: f32,
}

/// Bounded safe recovery command (guaranteed finite and tilt-bounded by TCB invariants).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecoveryCmd {
    pub engaged: bool,
    pub accel_xy: [f32; 2],
    pub lift_margin: f32,
    pub barrier_value: f32,
}
