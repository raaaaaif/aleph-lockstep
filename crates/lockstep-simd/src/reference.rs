//! Immutable Ring-0 Reference Scalar Implementation of the 32-Drone Monte-Carlo / Swarm
//! 6-DoF Physics-to-Firmware Hot-Path Batch Kernel (`reference_batch_step_32`).
//!
//! For each of N=32 concurrent drones per 8 kHz tick, computes:
//! 1. Unit quaternion normalization (`inv_n = 1.0 / sqrt(qx^2 + qy^2 + qz^2 + qw^2)`)
//! 2. Full 3x3 body rotation matrix `R(q)^T`:
//!    - Body-frame gravity `g_body = R(q)^T * [0, 0, g]`
//!    - Body-frame velocity `v_body = R(q)^T * v_world`
//! 3. Quadratic aerodynamic body drag `a_drag = -c_d * |v_body| * v_body`
//! 4. Proper specific-force IMU acceleration `a_proper = accel_lin + a_drag + g_body`
//! 5. FLU -> FRD frame conversion + ISA barometric pressure `101325.0 - 12.0 * alt`
//! 6. 144-byte Betaflight FDM + 40-byte RC wire serialization + 16-byte `<4f` servo unpack
//!    + 4-motor quadratic thrust `T_i = k_t * m_i^2`

pub const BATCH_DRONES: usize = 32;
pub const FDM_SIZE: usize = 144;
pub const RC_SIZE: usize = 40;
pub const SERVO_SIZE: usize = 16;
pub const SEA_LEVEL_PA: f64 = 101_325.0;
pub const GRAVITY_MPS2: f64 = 9.80665;
pub const DRAG_COEFF: f64 = 0.042;
pub const MOTOR_KT: f64 = 12.5;
pub const RC_CENTER: u16 = 1500;

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct BatchDroneIn {
    pub timestamp_s: f64,
    pub accel_lin: [f64; 3],
    pub gyro_flu: [f64; 3],
    pub world_pos: [f64; 7], // [qx, qy, qz, qw, px, py, pz]
    pub world_vel: [f64; 6], // [wx, wy, wz, vx, vy, vz]
    pub rc6: [u16; 6],
    pub servo_raw: [u8; SERVO_SIZE],
}

impl BatchDroneIn {
    pub const fn zeroed() -> Self {
        Self {
            timestamp_s: 0.0,
            accel_lin: [0.0; 3],
            gyro_flu: [0.0; 3],
            world_pos: [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
            world_vel: [0.0; 6],
            rc6: [RC_CENTER; 6],
            servo_raw: [0; SERVO_SIZE],
        }
    }
}

#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct BatchDroneOut {
    pub fdm: [u8; FDM_SIZE],
    pub rc: [u8; RC_SIZE],
    pub motors: [f64; 4],
    pub thrust_n: [f64; 4],
}

impl BatchDroneOut {
    pub const fn zeroed() -> Self {
        Self {
            fdm: [0; FDM_SIZE],
            rc: [0; RC_SIZE],
            motors: [0.0; 4],
            thrust_n: [0.0; 4],
        }
    }
}

/// Immutable scalar reference implementation (Ring-0 0-bit BLAKE3 ground truth).
#[inline(always)]
pub fn reference_batch_step_32(
    inputs: &[BatchDroneIn; BATCH_DRONES],
    outputs: &mut [BatchDroneOut; BATCH_DRONES],
) {
    let mut d = 0;
    while d < BATCH_DRONES {
        let x = &inputs[d];
        let o = &mut outputs[d];

        // 1. Unit quaternion normalization (exact IEEE-754 sqrt + div, non-FMA)
        let qx0 = x.world_pos[0];
        let qy0 = x.world_pos[1];
        let qz0 = x.world_pos[2];
        let qw0 = x.world_pos[3];
        let q_norm = libm::sqrt(qx0 * qx0 + qy0 * qy0 + qz0 * qz0 + qw0 * qw0);
        let inv_q = 1.0 / q_norm;
        let qx = qx0 * inv_q;
        let qy = qy0 * inv_q;
        let qz = qz0 * inv_q;
        let qw = qw0 * inv_q;

        // 2. Full R(q)^T rotation matrix rows
        let xx = qx * qx;
        let yy = qy * qy;
        let zz = qz * qz;
        let xy = qx * qy;
        let xz = qx * qz;
        let yz = qy * qz;
        let wx = qw * qx;
        let wy = qw * qy;
        let wz = qw * qz;

        let r00 = 1.0 - 2.0 * (yy + zz);
        let r01 = 2.0 * (xy + wz);
        let r02 = 2.0 * (xz - wy);
        let r10 = 2.0 * (xy - wz);
        let r11 = 1.0 - 2.0 * (xx + zz);
        let r12 = 2.0 * (yz + wx);
        let r20 = 2.0 * (xz + wy);
        let r21 = 2.0 * (yz - wx);
        let r22 = 1.0 - 2.0 * (xx + yy);

        // Body-frame velocity v_b = R(q)^T * v_w and speed |v_b|
        let vx = x.world_vel[3];
        let vy = x.world_vel[4];
        let vz = x.world_vel[5];
        let vbx = r00 * vx + r01 * vy + r02 * vz;
        let vby = r10 * vx + r11 * vy + r12 * vz;
        let vbz = r20 * vx + r21 * vy + r22 * vz;
        let speed = libm::sqrt(vbx * vbx + vby * vby + vbz * vbz);
        let drag_scale = DRAG_COEFF * speed;

        // 3. Proper body-frame accelerometer = accel_lin - drag + R(q)^T * [0, 0, g]
        let ax = (x.accel_lin[0] - drag_scale * vbx) + r02 * GRAVITY_MPS2;
        let ay = (x.accel_lin[1] - drag_scale * vby) + r12 * GRAVITY_MPS2;
        let az = (x.accel_lin[2] - drag_scale * vbz) + r22 * GRAVITY_MPS2;

        let baro = SEA_LEVEL_PA - 12.0 * x.world_pos[6];

        let fdm_vals: [f64; 18] = [
            x.timestamp_s,
            x.gyro_flu[0],
            -x.gyro_flu[1],
            -x.gyro_flu[2],
            ax,
            -ay,
            -az,
            qw,
            qx,
            -qy,
            -qz,
            vx,
            vy,
            vz,
            x.world_pos[4],
            x.world_pos[5],
            x.world_pos[6],
            baro,
        ];

        // Scalar byte-by-byte FDM serialization
        let mut i = 0;
        while i < 18 {
            let b = fdm_vals[i].to_le_bytes();
            let off = i * 8;
            let mut j = 0;
            while j < 8 {
                o.fdm[off + j] = b[j];
                j += 1;
            }
            i += 1;
        }

        // Scalar RC serialization
        let ts_b = x.timestamp_s.to_le_bytes();
        let mut j = 0;
        while j < 8 {
            o.rc[j] = ts_b[j];
            j += 1;
        }
        let mut c = 0;
        while c < 16 {
            let v = if c < 6 { x.rc6[c] } else { RC_CENTER };
            let cb = v.to_le_bytes();
            o.rc[8 + c * 2] = cb[0];
            o.rc[8 + c * 2 + 1] = cb[1];
            c += 1;
        }

        // Scalar servo unpack + quadratic rotor thrust T_i = k_t * m_i^2
        let mut m = 0;
        while m < 4 {
            let off = m * 4;
            let f = f32::from_le_bytes([
                x.servo_raw[off],
                x.servo_raw[off + 1],
                x.servo_raw[off + 2],
                x.servo_raw[off + 3],
            ]) as f64;
            o.motors[m] = f;
            o.thrust_n[m] = MOTOR_KT * (f * f);
            m += 1;
        }

        d += 1;
    }
}
