//! Real Betaflight MSP v1 (`$M<`/`$M>`, XOR) and MSP v2 (`$X<`/`$X>`, CRC8-DVB-S2 `0xD5`)
//! wire protocol codecs for Aleph <-> STM32 flight-controller HITL telemetry and RC injection.

pub const MSP_RAW_IMU: u16 = 102;
pub const MSP_MOTOR: u16 = 104;
pub const MSP_ATTITUDE: u16 = 108;
pub const MSP_STATUS_EX: u16 = 150;
pub const MSP_SET_RAW_RC: u16 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MspDir {
    Request,  // '<'
    Response, // '>'
    Error,    // '!'
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MspFrame {
    pub version: u8, // 1 or 2
    pub dir: MspDir,
    pub flags: u8,
    pub cmd: u16,
    pub payload: Vec<u8>,
}

/// Standard Betaflight MSP v2 CRC8-DVB-S2 (`poly = 0xD5`).
#[inline]
pub fn crc8_dvb_s2(mut crc: u8, byte: u8) -> u8 {
    crc ^= byte;
    for _ in 0..8 {
        if (crc & 0x80) != 0 {
            crc = (crc << 1) ^ 0xD5;
        } else {
            crc <<= 1;
        }
    }
    crc
}

pub fn encode_msp_v1(dir: MspDir, cmd: u8, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= 255);
    let mut out = Vec::with_capacity(6 + payload.len());
    out.push(b'$');
    out.push(b'M');
    out.push(match dir {
        MspDir::Request => b'<',
        MspDir::Response => b'>',
        MspDir::Error => b'!',
    });
    let len = payload.len() as u8;
    out.push(len);
    out.push(cmd);
    let mut cksum = len ^ cmd;
    for &b in payload {
        cksum ^= b;
        out.push(b);
    }
    out.push(cksum);
    out
}

pub fn encode_msp_v2(dir: MspDir, flags: u8, cmd: u16, payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= u16::MAX as usize);
    let mut out = Vec::with_capacity(9 + payload.len());
    out.push(b'$');
    out.push(b'X');
    out.push(match dir {
        MspDir::Request => b'<',
        MspDir::Response => b'>',
        MspDir::Error => b'!',
    });
    let cmd_le = cmd.to_le_bytes();
    let len_le = (payload.len() as u16).to_le_bytes();
    out.push(flags);
    out.extend_from_slice(&cmd_le);
    out.extend_from_slice(&len_le);
    out.extend_from_slice(payload);

    let mut crc = 0u8;
    crc = crc8_dvb_s2(crc, flags);
    crc = crc8_dvb_s2(crc, cmd_le[0]);
    crc = crc8_dvb_s2(crc, cmd_le[1]);
    crc = crc8_dvb_s2(crc, len_le[0]);
    crc = crc8_dvb_s2(crc, len_le[1]);
    for &b in payload {
        crc = crc8_dvb_s2(crc, b);
    }
    out.push(crc);
    out
}

/// Decode one complete MSP v1 or MSP v2 frame from the front of `buf`.
/// Returns `Ok(Some((frame, bytes_consumed)))`, `Ok(None)` if incomplete, or `Err(msg)` on CRC/header error.
pub fn decode_msp(buf: &[u8]) -> Result<Option<(MspFrame, usize)>, &'static str> {
    let Some(start) = buf.iter().position(|&b| b == b'$') else {
        return Ok(None);
    };
    let s = &buf[start..];
    if s.len() < 6 {
        return Ok(None);
    }
    let dir = match s[2] {
        b'<' => MspDir::Request,
        b'>' => MspDir::Response,
        b'!' => MspDir::Error,
        _ => return Err("bad msp direction byte"),
    };
    match s[1] {
        b'M' => {
            let len = s[3] as usize;
            let total = 6 + len;
            if s.len() < total {
                return Ok(None);
            }
            let cmd = s[4];
            let payload = &s[5..5 + len];
            let mut cksum = (len as u8) ^ cmd;
            for &b in payload {
                cksum ^= b;
            }
            if cksum != s[5 + len] {
                return Err("msp v1 xor checksum mismatch");
            }
            Ok(Some((
                MspFrame {
                    version: 1,
                    dir,
                    flags: 0,
                    cmd: cmd as u16,
                    payload: payload.to_vec(),
                },
                start + total,
            )))
        }
        b'X' => {
            if s.len() < 9 {
                return Ok(None);
            }
            let flags = s[3];
            let cmd = u16::from_le_bytes([s[4], s[5]]);
            let len = u16::from_le_bytes([s[6], s[7]]) as usize;
            let total = 9 + len;
            if s.len() < total {
                return Ok(None);
            }
            let payload = &s[8..8 + len];
            let mut crc = 0u8;
            for &b in &s[3..8 + len] {
                crc = crc8_dvb_s2(crc, b);
            }
            if crc != s[8 + len] {
                return Err("msp v2 crc8-dvb-s2 mismatch");
            }
            Ok(Some((
                MspFrame {
                    version: 2,
                    dir,
                    flags,
                    cmd,
                    payload: payload.to_vec(),
                },
                start + total,
            )))
        }
        _ => Err("bad msp version byte"),
    }
}

pub fn pack_raw_imu(acc: [i16; 3], gyro: [i16; 3], mag: [i16; 3]) -> [u8; 18] {
    let mut b = [0u8; 18];
    let vals = [acc[0], acc[1], acc[2], gyro[0], gyro[1], gyro[2], mag[0], mag[1], mag[2]];
    for (i, v) in vals.iter().enumerate() {
        b[i * 2..i * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }
    b
}

pub fn pack_attitude(roll_decideg: i16, pitch_decideg: i16, yaw_deg: i16) -> [u8; 6] {
    let mut b = [0u8; 6];
    b[0..2].copy_from_slice(&roll_decideg.to_le_bytes());
    b[2..4].copy_from_slice(&pitch_decideg.to_le_bytes());
    b[4..6].copy_from_slice(&yaw_deg.to_le_bytes());
    b
}

pub fn pack_motors(motors_us: [u16; 4]) -> [u8; 16] {
    let mut b = [0u8; 16];
    for (i, m) in motors_us.iter().enumerate() {
        b[i * 2..i * 2 + 2].copy_from_slice(&m.to_le_bytes());
    }
    b
}

pub fn pack_rc_channels(rc: &[u16; 8]) -> [u8; 16] {
    let mut b = [0u8; 16];
    for (i, ch) in rc.iter().enumerate() {
        b[i * 2..i * 2 + 2].copy_from_slice(&ch.to_le_bytes());
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msp_v1_roundtrip_and_corruption_reject() {
        let imu = pack_raw_imu([10, -20, 512], [120, -45, 33], [0, 0, 0]);
        let wire = encode_msp_v1(MspDir::Response, MSP_RAW_IMU as u8, &imu);
        let (f, used) = decode_msp(&wire).unwrap().unwrap();
        assert_eq!(used, wire.len());
        assert_eq!(f.version, 1);
        assert_eq!(f.cmd, MSP_RAW_IMU);
        assert_eq!(f.payload, imu);

        let mut bad = wire.clone();
        bad[8] ^= 0x01;
        assert!(decode_msp(&bad).is_err());
    }

    #[test]
    fn msp_v2_roundtrip_and_crc8_reject() {
        let rc = pack_rc_channels(&[1500, 1500, 1450, 1500, 1800, 1800, 1000, 1000]);
        let wire = encode_msp_v2(MspDir::Request, 0, MSP_SET_RAW_RC, &rc);
        let (f, used) = decode_msp(&wire).unwrap().unwrap();
        assert_eq!(used, wire.len());
        assert_eq!(f.version, 2);
        assert_eq!(f.cmd, MSP_SET_RAW_RC);
        assert_eq!(f.payload, rc);

        let mut bad = wire.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x80;
        assert!(decode_msp(&bad).is_err());
    }
}
