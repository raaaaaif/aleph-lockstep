//! `lockstep-fc-worker`: Separate OS process communicating over 128-byte cache-line-aligned
//! Wait-Free Shared-Memory Seqlock (`ShmLockstepSlot`) for Tier-4 8 kHz roofline & multi-drone
//! scaling benchmarks.

use std::env;
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::sync::atomic::Ordering;
use std::thread;

use lockstep_core::fast_marshal::{FDM_SIZE, RC_SIZE, SERVO_SIZE};
use lockstep_core::shm_proto::{SHM_MAGIC, SHM_SLOT_BYTES, ShmLockstepSlot};

#[inline(always)]
fn hw_ticks() -> u64 {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        let val: u64;
        core::arch::asm!("mrs {}, cntvct_el0", out(reg) val, options(nomem, nostack, preserves_flags));
        val
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        0
    }
}

/// Deterministic 8 kHz Quad-X gyro-LPF + PID + Betaflight native motor mixer (`[BR, FR, BL, FL]`).
struct FcAxisState {
    lpf_gyro: [f64; 3],
    prev_gyro: [f64; 3],
    integ: [f64; 3],
}

impl FcAxisState {
    fn new() -> Self {
        Self {
            lpf_gyro: [0.0; 3],
            prev_gyro: [0.0; 3],
            integ: [0.0; 3],
        }
    }

    #[inline(always)]
    fn step(&mut self, fdm: &[u8; FDM_SIZE], rc: &[u8; RC_SIZE], out: &mut [u8; SERVO_SIZE]) {
        let gx = f64::from_le_bytes(fdm[8..16].try_into().unwrap());
        let gy = f64::from_le_bytes(fdm[16..24].try_into().unwrap());
        let gz = f64::from_le_bytes(fdm[24..32].try_into().unwrap());

        let rc_roll = u16::from_le_bytes([rc[8], rc[9]]) as f64;
        let rc_pitch = u16::from_le_bytes([rc[10], rc[11]]) as f64;
        let rc_thr = u16::from_le_bytes([rc[12], rc[13]]) as f64;
        let rc_yaw = u16::from_le_bytes([rc[14], rc[15]]) as f64;
        let rc_arm = u16::from_le_bytes([rc[16], rc[17]]);

        if rc_arm < 1700 {
            for i in 0..4 {
                out[i * 4..(i + 1) * 4].copy_from_slice(&0.0f32.to_le_bytes());
            }
            self.integ = [0.0; 3];
            return;
        }

        let sp = [
            (rc_roll - 1500.0) / 500.0 * 3.5,
            (rc_pitch - 1500.0) / 500.0 * 3.5,
            (rc_yaw - 1500.0) / 500.0 * 2.5,
        ];
        let gyro = [gx, gy, gz];
        let alpha = 0.22;
        let dt = 0.000125;
        let kp = [0.055, 0.055, 0.080];
        let ki = [0.08, 0.08, 0.04];
        let kd = [0.00045, 0.00045, 0.0];

        let mut u = [0.0; 3];
        for i in 0..3 {
            self.lpf_gyro[i] += alpha * (gyro[i] - self.lpf_gyro[i]);
            let err = sp[i] - self.lpf_gyro[i];
            self.integ[i] = (self.integ[i] + err * dt).clamp(-0.2, 0.2);
            let d = (self.lpf_gyro[i] - self.prev_gyro[i]) / dt;
            self.prev_gyro[i] = self.lpf_gyro[i];
            u[i] = kp[i] * err + ki[i] * self.integ[i] - kd[i] * d;
        }

        let thr = ((rc_thr - 1000.0) / 1000.0).clamp(0.0, 1.0);
        let idle = 0.055;
        let base = idle + thr * (1.0 - idle);
        // Betaflight Quad-X props-out: BR(0), FR(1), BL(2), FL(3)
        let m = [
            (base - u[0] + u[1] - u[2]).clamp(0.0, 1.0) as f32,
            (base - u[0] - u[1] + u[2]).clamp(0.0, 1.0) as f32,
            (base + u[0] + u[1] + u[2]).clamp(0.0, 1.0) as f32,
            (base + u[0] - u[1] - u[2]).clamp(0.0, 1.0) as f32,
        ];
        for (i, val) in m.iter().enumerate() {
            out[i * 4..(i + 1) * 4].copy_from_slice(&val.to_le_bytes());
        }
    }
}

fn run_slot(slot_ptr: usize) {
    let slot = unsafe { &mut *(slot_ptr as *mut ShmLockstepSlot) };
    let mut fc = FcAxisState::new();
    let mut seen_seq = 0u64;
    let mut fdm = [0u8; FDM_SIZE];
    let mut rc = [0u8; RC_SIZE];
    let mut servo = [0u8; SERVO_SIZE];

    loop {
        let req = slot.req_hdr.req_seq.load(Ordering::Acquire);
        if req > seen_seq {
            let t0 = hw_ticks();
            fdm.copy_from_slice(&slot.payload.fdm);
            rc.copy_from_slice(&slot.payload.rc);
            fc.step(&fdm, &rc, &mut servo);
            let t1 = hw_ticks();
            slot.resp.servo.copy_from_slice(&servo);
            slot.resp
                .fc_compute_cntvct
                .store(t1.wrapping_sub(t0), Ordering::Relaxed);
            slot.resp.fc_rx_cntvct.store(t0, Ordering::Relaxed);
            slot.resp.resp_seq.store(req, Ordering::Release);
            seen_seq = req;
        } else {
            if slot.req_hdr.shutdown.load(Ordering::Acquire) != 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: lockstep-fc-worker <shm_path> <slots>");
        std::process::exit(2);
    }
    let path = &args[1];
    let slots: usize = args[2].parse().expect("valid slots count");
    let map_len = (slots * SHM_SLOT_BYTES).max(4096);

    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
        .expect("open shm file");
    file.set_len(map_len as u64).expect("set shm len");

    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            map_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    assert_ne!(ptr, libc::MAP_FAILED, "mmap failed");
    let base = ptr.cast::<u8>();
    unsafe {
        std::ptr::write_bytes(base, 0, map_len);
    }
    for r in 0..slots {
        let s = unsafe { &mut *(base.add(r * SHM_SLOT_BYTES).cast::<ShmLockstepSlot>()) };
        s.req_hdr.magic.store(SHM_MAGIC, Ordering::Release);
    }
    println!("READY slots={slots} bytes={map_len}");

    let mut handles = Vec::with_capacity(slots);
    for r in 0..slots {
        let addr = unsafe { base.add(r * SHM_SLOT_BYTES) as usize };
        handles.push(thread::spawn(move || run_slot(addr)));
    }
    for h in handles {
        let _ = h.join();
    }
    unsafe {
        libc::munmap(ptr, map_len);
    }
}
