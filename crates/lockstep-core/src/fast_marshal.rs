//! Wire-exact Betaflight SITL packet marshaling (`#![no_std]`, zero heap, `#![forbid(unsafe_code)]`).
//!
//! This module is the mutable Axis-A Systems RSI target (`FAST_MARSHAL_TAG`).
//! Every revision is cryptographically gated by Elodin's 256-bit BLAKE3 determinism witness:
//! changing even 1 bit of any packed FDM/RC/motor byte fails verification immediately.

pub const FDM_SIZE: usize = 144; // 18 x f64 LE
pub const RC_SIZE: usize = 40; // 1 x f64 LE + 16 x u16 LE
pub const SERVO_SIZE: usize = 16; // 4 x f32 LE
pub const SEA_LEVEL_PA: f64 = 101_325.0;
pub const RC_CENTER: u16 = 1500;

pub const FAST_MARSHAL_TAG: &str = "sys_gen0_baseline";

/// Reference immutable baseline pack for bitwise differential testing inside `#![no_std]`.
#[inline(never)]
pub fn reference_pack_fdm(
    timestamp_s: f64,
    accel_flu: [f64; 3],
    gyro_flu: [f64; 3],
    world_pos: [f64; 7],
    world_vel: [f64; 6],
    out: &mut [u8; FDM_SIZE],
) {
    let vals: [f64; 18] = [
        timestamp_s,
        gyro_flu[0],
        -gyro_flu[1],
        -gyro_flu[2],
        accel_flu[0],
        -accel_flu[1],
        -accel_flu[2],
        world_pos[3],
        world_pos[0],
        -world_pos[1],
        -world_pos[2],
        world_vel[3],
        world_vel[4],
        world_vel[5],
        world_pos[4],
        world_pos[5],
        world_pos[6],
        SEA_LEVEL_PA - 12.0 * world_pos[6],
    ];
    let mut i = 0;
    while i < 18 {
        let b = vals[i].to_le_bytes();
        let off = i * 8;
        out[off] = b[0];
        out[off + 1] = b[1];
        out[off + 2] = b[2];
        out[off + 3] = b[3];
        out[off + 4] = b[4];
        out[off + 5] = b[5];
        out[off + 6] = b[6];
        out[off + 7] = b[7];
        i += 1;
    }
}

/// Mutable Axis-A hot-path FDM/RC marshaler.
#[inline(always)]
pub fn pack_fdm_fast(
    timestamp_s: f64,
    accel_flu: [f64; 3],
    gyro_flu: [f64; 3],
    world_pos: [f64; 7],
    world_vel: [f64; 6],
    out: &mut [u8; FDM_SIZE],
) {
    let vals: [f64; 18] = [
        timestamp_s,
        gyro_flu[0],
        -gyro_flu[1],
        -gyro_flu[2],
        accel_flu[0],
        -accel_flu[1],
        -accel_flu[2],
        world_pos[3],
        world_pos[0],
        -world_pos[1],
        -world_pos[2],
        world_vel[3],
        world_vel[4],
        world_vel[5],
        world_pos[4],
        world_pos[5],
        world_pos[6],
        SEA_LEVEL_PA - 12.0 * world_pos[6],
    ];

    out[0..8].copy_from_slice(&vals[0].to_le_bytes());
    out[8..16].copy_from_slice(&vals[1].to_le_bytes());
    out[16..24].copy_from_slice(&vals[2].to_le_bytes());
    out[24..32].copy_from_slice(&vals[3].to_le_bytes());
    out[32..40].copy_from_slice(&vals[4].to_le_bytes());
    out[40..48].copy_from_slice(&vals[5].to_le_bytes());
    out[48..56].copy_from_slice(&vals[6].to_le_bytes());
    out[56..64].copy_from_slice(&vals[7].to_le_bytes());
    out[64..72].copy_from_slice(&vals[8].to_le_bytes());
    out[72..80].copy_from_slice(&vals[9].to_le_bytes());
    out[80..88].copy_from_slice(&vals[10].to_le_bytes());
    out[88..96].copy_from_slice(&vals[11].to_le_bytes());
    out[96..104].copy_from_slice(&vals[12].to_le_bytes());
    out[104..112].copy_from_slice(&vals[13].to_le_bytes());
    out[112..120].copy_from_slice(&vals[14].to_le_bytes());
    out[120..128].copy_from_slice(&vals[15].to_le_bytes());
    out[128..136].copy_from_slice(&vals[16].to_le_bytes());
    out[136..144].copy_from_slice(&vals[17].to_le_bytes());
}

#[inline(always)]
pub fn pack_rc_fast(timestamp_s: f64, rc6: [u16; 6], out: &mut [u8; RC_SIZE]) {
    out[0..8].copy_from_slice(&timestamp_s.to_le_bytes());

    out[8..10].copy_from_slice(&rc6[0].to_le_bytes());
    out[10..12].copy_from_slice(&rc6[1].to_le_bytes());
    out[12..14].copy_from_slice(&rc6[2].to_le_bytes());
    out[14..16].copy_from_slice(&rc6[3].to_le_bytes());
    out[16..18].copy_from_slice(&rc6[4].to_le_bytes());
    out[18..20].copy_from_slice(&rc6[5].to_le_bytes());

    let center = RC_CENTER.to_le_bytes();
    out[20..22].copy_from_slice(&center);
    out[22..24].copy_from_slice(&center);
    out[24..26].copy_from_slice(&center);
    out[26..28].copy_from_slice(&center);
    out[28..30].copy_from_slice(&center);
    out[30..32].copy_from_slice(&center);
    out[32..34].copy_from_slice(&center);
    out[34..36].copy_from_slice(&center);
    out[36..38].copy_from_slice(&center);
    out[38..40].copy_from_slice(&center);
}

#[inline(always)]
pub fn unpack_servo_fast(buf: &[u8; SERVO_SIZE]) -> [f64; 4] {
    [
        f32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as f64,
        f32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as f64,
        f32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as f64,
        f32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as f64,
    ]
}
