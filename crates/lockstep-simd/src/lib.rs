#![no_std]

pub mod evolved;
pub mod reference;

pub use evolved::{BATCH_KERNEL_TAG, evolved_batch_step_32};
pub use reference::{
    BATCH_DRONES, BatchDroneIn, BatchDroneOut, DRAG_COEFF, FDM_SIZE, GRAVITY_MPS2, MOTOR_KT,
    RC_CENTER, RC_SIZE, SEA_LEVEL_PA, SERVO_SIZE, reference_batch_step_32,
};

/// Canonical 64-bit FNV-1a digest over 64 deterministic 32-drone ticks (`ARM64 == Cortex-M7 == WASM32`).
pub fn canonical_batch_selftest_digest(use_evolved: bool) -> (u64, bool) {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut all_exact = true;
    let mut inp = [BatchDroneIn::zeroed(); BATCH_DRONES];
    let mut out_ref = [BatchDroneOut::zeroed(); BATCH_DRONES];
    let mut out_evo = [BatchDroneOut::zeroed(); BATCH_DRONES];

    let mut tick: u32 = 0;
    while tick < 64 {
        let mut d: usize = 0;
        while d < BATCH_DRONES {
            let kf = ((tick as usize) * BATCH_DRONES + d + 1) as f64;
            let ts = (tick as f64) * 0.000125;
            let qx = 0.011 * ((d as f64) - 15.5) * 0.1;
            let qy = -0.017 * (((tick & 15) as f64) - 7.5) * 0.1;
            let qz = 0.013 * ((d as f64) - 10.0) * 0.1;
            let qw = 0.995 - 0.0001 * (d as f64);
            let s0 = (0.25 + 0.002 * (kf % 100.0)) as f32;
            let s1 = (0.30 + 0.001 * (kf % 80.0)) as f32;
            let s2 = (0.28 + 0.0015 * (kf % 90.0)) as f32;
            let s3 = (0.32 + 0.0012 * (kf % 70.0)) as f32;
            let mut srv = [0u8; SERVO_SIZE];
            srv[0..4].copy_from_slice(&s0.to_le_bytes());
            srv[4..8].copy_from_slice(&s1.to_le_bytes());
            srv[8..12].copy_from_slice(&s2.to_le_bytes());
            srv[12..16].copy_from_slice(&s3.to_le_bytes());
            inp[d] = BatchDroneIn {
                timestamp_s: ts,
                accel_lin: [0.15 * (d as f64), -0.25, 0.40 + 0.01 * (tick as f64)],
                gyro_flu: [0.5 * (d as f64), -0.35, 0.12 * ((tick & 7) as f64)],
                world_pos: [qx, qy, qz, qw, 1.5 * (d as f64), -0.4 * (d as f64), 2.0 + 0.01 * kf],
                world_vel: [0.5, -0.3, 0.1, 2.0 + 0.1 * (d as f64), -1.0, 0.25],
                rc6: [
                    1500 + ((d * 7) as u16),
                    1500 - ((d * 5) as u16),
                    1400 + ((tick & 63) as u16),
                    1500,
                    1800,
                    1800,
                ],
                servo_raw: srv,
            };
            d += 1;
        }

        reference_batch_step_32(&inp, &mut out_ref);
        if use_evolved {
            evolved_batch_step_32(&inp, &mut out_evo);
        } else {
            out_evo = out_ref;
        }

        let mut i = 0;
        while i < BATCH_DRONES {
            if out_evo[i].fdm != out_ref[i].fdm
                || out_evo[i].rc != out_ref[i].rc
                || out_evo[i].motors[0].to_bits() != out_ref[i].motors[0].to_bits()
                || out_evo[i].motors[1].to_bits() != out_ref[i].motors[1].to_bits()
                || out_evo[i].motors[2].to_bits() != out_ref[i].motors[2].to_bits()
                || out_evo[i].motors[3].to_bits() != out_ref[i].motors[3].to_bits()
                || out_evo[i].thrust_n[0].to_bits() != out_ref[i].thrust_n[0].to_bits()
                || out_evo[i].thrust_n[1].to_bits() != out_ref[i].thrust_n[1].to_bits()
                || out_evo[i].thrust_n[2].to_bits() != out_ref[i].thrust_n[2].to_bits()
                || out_evo[i].thrust_n[3].to_bits() != out_ref[i].thrust_n[3].to_bits()
            {
                all_exact = false;
            }
            let target = &out_evo[i];
            let mut b = 0;
            while b < FDM_SIZE {
                h ^= target.fdm[b] as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
                b += 1;
            }
            let mut r = 0;
            while r < RC_SIZE {
                h ^= target.rc[r] as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
                r += 1;
            }
            let mut m = 0;
            while m < 4 {
                h ^= target.motors[m].to_bits();
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
                h ^= target.thrust_n[m].to_bits();
                h = h.wrapping_mul(0x0000_0100_0000_01b3);
                m += 1;
            }
            i += 1;
        }
        tick += 1;
    }
    (h, all_exact)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_kernel_matches_reference_0bit() {
        let (h_ref, ok_ref) = canonical_batch_selftest_digest(false);
        let (h_evo, ok_evo) = canonical_batch_selftest_digest(true);
        assert!(ok_ref && ok_evo);
        assert_eq!(h_ref, h_evo);
    }
}
