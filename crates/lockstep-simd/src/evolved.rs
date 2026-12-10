//! Mutable Axis-A Computer-Architecture Systems RSI Genome (`evolved.rs`).

use crate::reference::{
    BATCH_DRONES, BatchDroneIn, BatchDroneOut, DRAG_COEFF, GRAVITY_MPS2, MOTOR_KT, SEA_LEVEL_PA,
};
#[cfg(not(target_arch = "aarch64"))]
use crate::reference::RC_CENTER;

pub const BATCH_KERNEL_TAG: &str = "simd_gen1_neon_pair_exact";

#[cfg(target_arch = "aarch64")]
use core::arch::aarch64::{
    float32x2_t, float64x2_t, vaddq_f64, vcvt_f64_f32, vdivq_f64, vdupq_n_f64, vld1_f32,
    vld1q_f64, vmulq_f64, vst1q_f64, vsqrtq_f64, vsubq_f64,
};

#[cfg(target_arch = "aarch64")]
static RC_CENTER_BYTES: [u8; 20] = [
    0xdc, 0x05, 0xdc, 0x05, 0xdc, 0x05, 0xdc, 0x05, 0xdc, 0x05, 0xdc, 0x05, 0xdc, 0x05,
    0xdc, 0x05, 0xdc, 0x05, 0xdc, 0x05,
];

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn load_pair(a: f64, b: f64) -> float64x2_t {
    let values = [a, b];
    unsafe { vld1q_f64(values.as_ptr()) }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn store_pair(value: float64x2_t) -> [f64; 2] {
    let mut values = [0.0; 2];
    unsafe { vst1q_f64(values.as_mut_ptr(), value) };
    values
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
#[allow(clippy::too_many_arguments)]
unsafe fn write_drone_output(
    x: &BatchDroneIn,
    o: &mut BatchDroneOut,
    ax: f64,
    ay: f64,
    az: f64,
    qx: f64,
    qy: f64,
    qz: f64,
    qw: f64,
    baro: f64,
) {
    let dst = o.fdm.as_mut_ptr().cast::<f64>();
    unsafe {
        core::ptr::write_unaligned(dst.add(0), x.timestamp_s);
        core::ptr::write_unaligned(dst.add(1), x.gyro_flu[0]);
        core::ptr::write_unaligned(dst.add(2), -x.gyro_flu[1]);
        core::ptr::write_unaligned(dst.add(3), -x.gyro_flu[2]);
        core::ptr::write_unaligned(dst.add(4), ax);
        core::ptr::write_unaligned(dst.add(5), -ay);
        core::ptr::write_unaligned(dst.add(6), -az);
        core::ptr::write_unaligned(dst.add(7), qw);
        core::ptr::write_unaligned(dst.add(8), qx);
        core::ptr::write_unaligned(dst.add(9), -qy);
        core::ptr::write_unaligned(dst.add(10), -qz);
        core::ptr::write_unaligned(dst.add(11), x.world_vel[3]);
        core::ptr::write_unaligned(dst.add(12), x.world_vel[4]);
        core::ptr::write_unaligned(dst.add(13), x.world_vel[5]);
        core::ptr::write_unaligned(dst.add(14), x.world_pos[4]);
        core::ptr::write_unaligned(dst.add(15), x.world_pos[5]);
        core::ptr::write_unaligned(dst.add(16), x.world_pos[6]);
        core::ptr::write_unaligned(dst.add(17), baro);

        core::ptr::write_unaligned(o.rc.as_mut_ptr().cast::<f64>(), x.timestamp_s);
        let mut c = 0;
        while c < 6 {
            core::ptr::write_unaligned(o.rc.as_mut_ptr().add(8 + c * 2).cast::<u16>(), x.rc6[c]);
            c += 1;
        }
        core::ptr::copy_nonoverlapping(
            RC_CENTER_BYTES.as_ptr(),
            o.rc.as_mut_ptr().add(20),
            RC_CENTER_BYTES.len(),
        );
    }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
unsafe fn evolved_batch_step_32_neon(
    inputs: &[BatchDroneIn; BATCH_DRONES],
    outputs: &mut [BatchDroneOut; BATCH_DRONES],
) {
    let (one, two, twelve, sea_level, gravity, drag_coeff, motor_kt) = unsafe {
        (
            vdupq_n_f64(1.0),
            vdupq_n_f64(2.0),
            vdupq_n_f64(12.0),
            vdupq_n_f64(SEA_LEVEL_PA),
            vdupq_n_f64(GRAVITY_MPS2),
            vdupq_n_f64(DRAG_COEFF),
            vdupq_n_f64(MOTOR_KT),
        )
    };

    let mut d = 0;
    while d < BATCH_DRONES {
        let x0 = &inputs[d];
        let x1 = &inputs[d + 1];

        let qx0 = unsafe { load_pair(x0.world_pos[0], x1.world_pos[0]) };
        let qy0 = unsafe { load_pair(x0.world_pos[1], x1.world_pos[1]) };
        let qz0 = unsafe { load_pair(x0.world_pos[2], x1.world_pos[2]) };
        let qw0 = unsafe { load_pair(x0.world_pos[3], x1.world_pos[3]) };

        let q_norm = unsafe {
            vsqrtq_f64(vaddq_f64(
                vaddq_f64(
                    vaddq_f64(vmulq_f64(qx0, qx0), vmulq_f64(qy0, qy0)),
                    vmulq_f64(qz0, qz0),
                ),
                vmulq_f64(qw0, qw0),
            ))
        };
        let inv_q = unsafe { vdivq_f64(one, q_norm) };
        let qx = unsafe { vmulq_f64(qx0, inv_q) };
        let qy = unsafe { vmulq_f64(qy0, inv_q) };
        let qz = unsafe { vmulq_f64(qz0, inv_q) };
        let qw = unsafe { vmulq_f64(qw0, inv_q) };

        let xx = unsafe { vmulq_f64(qx, qx) };
        let yy = unsafe { vmulq_f64(qy, qy) };
        let zz = unsafe { vmulq_f64(qz, qz) };
        let xy = unsafe { vmulq_f64(qx, qy) };
        let xz = unsafe { vmulq_f64(qx, qz) };
        let yz = unsafe { vmulq_f64(qy, qz) };
        let wx = unsafe { vmulq_f64(qw, qx) };
        let wy = unsafe { vmulq_f64(qw, qy) };
        let wz = unsafe { vmulq_f64(qw, qz) };

        let r00 = unsafe { vsubq_f64(one, vmulq_f64(two, vaddq_f64(yy, zz))) };
        let r01 = unsafe { vmulq_f64(two, vaddq_f64(xy, wz)) };
        let r02 = unsafe { vmulq_f64(two, vsubq_f64(xz, wy)) };
        let r10 = unsafe { vmulq_f64(two, vsubq_f64(xy, wz)) };
        let r11 = unsafe { vsubq_f64(one, vmulq_f64(two, vaddq_f64(xx, zz))) };
        let r12 = unsafe { vmulq_f64(two, vaddq_f64(yz, wx)) };
        let r20 = unsafe { vmulq_f64(two, vaddq_f64(xz, wy)) };
        let r21 = unsafe { vmulq_f64(two, vsubq_f64(yz, wx)) };
        let r22 = unsafe { vsubq_f64(one, vmulq_f64(two, vaddq_f64(xx, yy))) };

        let vx = unsafe { load_pair(x0.world_vel[3], x1.world_vel[3]) };
        let vy = unsafe { load_pair(x0.world_vel[4], x1.world_vel[4]) };
        let vz = unsafe { load_pair(x0.world_vel[5], x1.world_vel[5]) };

        let vbx = unsafe {
            vaddq_f64(
                vaddq_f64(vmulq_f64(r00, vx), vmulq_f64(r01, vy)),
                vmulq_f64(r02, vz),
            )
        };
        let vby = unsafe {
            vaddq_f64(
                vaddq_f64(vmulq_f64(r10, vx), vmulq_f64(r11, vy)),
                vmulq_f64(r12, vz),
            )
        };
        let vbz = unsafe {
            vaddq_f64(
                vaddq_f64(vmulq_f64(r20, vx), vmulq_f64(r21, vy)),
                vmulq_f64(r22, vz),
            )
        };

        let speed = unsafe {
            vsqrtq_f64(vaddq_f64(
                vaddq_f64(vmulq_f64(vbx, vbx), vmulq_f64(vby, vby)),
                vmulq_f64(vbz, vbz),
            ))
        };
        let drag_scale = unsafe { vmulq_f64(drag_coeff, speed) };

        let accel_x = unsafe { load_pair(x0.accel_lin[0], x1.accel_lin[0]) };
        let accel_y = unsafe { load_pair(x0.accel_lin[1], x1.accel_lin[1]) };
        let accel_z = unsafe { load_pair(x0.accel_lin[2], x1.accel_lin[2]) };

        let ax = unsafe {
            vaddq_f64(
                vsubq_f64(accel_x, vmulq_f64(drag_scale, vbx)),
                vmulq_f64(r02, gravity),
            )
        };
        let ay = unsafe {
            vaddq_f64(
                vsubq_f64(accel_y, vmulq_f64(drag_scale, vby)),
                vmulq_f64(r12, gravity),
            )
        };
        let az = unsafe {
            vaddq_f64(
                vsubq_f64(accel_z, vmulq_f64(drag_scale, vbz)),
                vmulq_f64(r22, gravity),
            )
        };

        let alt = unsafe { load_pair(x0.world_pos[6], x1.world_pos[6]) };
        let baro = unsafe { vsubq_f64(sea_level, vmulq_f64(twelve, alt)) };

        let qx_values = unsafe { store_pair(qx) };
        let qy_values = unsafe { store_pair(qy) };
        let qz_values = unsafe { store_pair(qz) };
        let qw_values = unsafe { store_pair(qw) };
        let ax_values = unsafe { store_pair(ax) };
        let ay_values = unsafe { store_pair(ay) };
        let az_values = unsafe { store_pair(az) };
        let baro_values = unsafe { store_pair(baro) };

        unsafe {
            write_drone_output(
                x0,
                &mut outputs[d],
                ax_values[0],
                ay_values[0],
                az_values[0],
                qx_values[0],
                qy_values[0],
                qz_values[0],
                qw_values[0],
                baro_values[0],
            );
            write_drone_output(
                x1,
                &mut outputs[d + 1],
                ax_values[1],
                ay_values[1],
                az_values[1],
                qx_values[1],
                qy_values[1],
                qz_values[1],
                qw_values[1],
                baro_values[1],
            );
        }

        let mut m = 0;
        while m < 4 {
            let off = m * 4;
            let f0 = f32::from_le_bytes([
                x0.servo_raw[off],
                x0.servo_raw[off + 1],
                x0.servo_raw[off + 2],
                x0.servo_raw[off + 3],
            ]);
            let f1 = f32::from_le_bytes([
                x1.servo_raw[off],
                x1.servo_raw[off + 1],
                x1.servo_raw[off + 2],
                x1.servo_raw[off + 3],
            ]);
            let servo_pair: [f32; 2] = [f0, f1];
            let servo32: float32x2_t = unsafe { vld1_f32(servo_pair.as_ptr()) };
            let motors = unsafe { vcvt_f64_f32(servo32) };
            let thrust = unsafe { vmulq_f64(motor_kt, vmulq_f64(motors, motors)) };
            let motor_values = unsafe { store_pair(motors) };
            let thrust_values = unsafe { store_pair(thrust) };

            outputs[d].motors[m] = motor_values[0];
            outputs[d + 1].motors[m] = motor_values[1];
            outputs[d].thrust_n[m] = thrust_values[0];
            outputs[d + 1].thrust_n[m] = thrust_values[1];
            m += 1;
        }

        d += 2;
    }
}

#[inline(always)]
pub fn evolved_batch_step_32(
    inputs: &[BatchDroneIn; BATCH_DRONES],
    outputs: &mut [BatchDroneOut; BATCH_DRONES],
) {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        evolved_batch_step_32_neon(inputs, outputs);
    }

    #[cfg(not(target_arch = "aarch64"))]
    {
        let mut d = 0;
        while d < BATCH_DRONES {
            let x = &inputs[d];
            let o = &mut outputs[d];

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

            let vx = x.world_vel[3];
            let vy = x.world_vel[4];
            let vz = x.world_vel[5];
            let vbx = r00 * vx + r01 * vy + r02 * vz;
            let vby = r10 * vx + r11 * vy + r12 * vz;
            let vbz = r20 * vx + r21 * vy + r22 * vz;
            let speed = libm::sqrt(vbx * vbx + vby * vby + vbz * vbz);
            let drag_scale = DRAG_COEFF * speed;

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
}
