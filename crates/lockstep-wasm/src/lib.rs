//! Pure `#![no_std]` WebAssembly (`wasm32-unknown-unknown`) verifier for `lockstep-core`.
//! Executes the EXACT same Rust `TcbWrappedKernel` (`l4v6_001`) and `TcbTwinWrapper`
//! (`meta_v2` champion) in the browser to prove `WASM32 == Apple ARM64 == STM32H747 Cortex-M7`.

#![no_std]

use core::panic::PanicInfo;
use lockstep_core::aleph_l4v6::run_canonical_selftest_hash;
use lockstep_core::fast_marshal::{FDM_SIZE, pack_fdm_fast, reference_pack_fdm};
use lockstep_core::twin_baseline::BaselineRealityTwin;
use lockstep_core::twin_types::{TcbTwinWrapper, TwinStepInput};

#[panic_handler]
fn wasm_panic(_info: &PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_l4v6_hash_lo() -> u32 {
    (run_canonical_selftest_hash() & 0xFFFF_FFFF) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_l4v6_hash_hi() -> u32 {
    (run_canonical_selftest_hash() >> 32) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_twin_hash_lo() -> u32 {
    (TcbTwinWrapper::canonical_selftest_digest() & 0xFFFF_FFFF) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_twin_hash_hi() -> u32 {
    (TcbTwinWrapper::canonical_selftest_digest() >> 32) as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_simd_hash_lo() -> u32 {
    let (h, exact) = lockstep_simd::canonical_batch_selftest_digest(true);
    if exact { (h & 0xFFFF_FFFF) as u32 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_simd_hash_hi() -> u32 {
    let (h, exact) = lockstep_simd::canonical_batch_selftest_digest(true);
    if exact { (h >> 32) as u32 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_twin_struct_bytes() -> u32 {
    TcbTwinWrapper::struct_bytes() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn wasm_marshal_exact() -> u32 {
    let mut a = [0u8; FDM_SIZE];
    let mut b = [0u8; FDM_SIZE];
    let mut k = 0u32;
    while k < 16 {
        let ts = (k as f64) * 0.000125;
        let acc = [0.2 * (k as f64), -0.1, 9.80665];
        let gyro = [0.5, -0.3, 0.1 * (k as f64)];
        let pos = [0.01, -0.02, 0.03, 0.999, 1.0, -2.0, 3.5];
        let vel = [0.1, 0.2, 0.3, 1.5, -0.5, 0.25];
        pack_fdm_fast(ts, acc, gyro, pos, vel, &mut a);
        reference_pack_fdm(ts, acc, gyro, pos, vel, &mut b);
        let mut i = 0;
        while i < FDM_SIZE {
            if a[i] != b[i] {
                return 0;
            }
            i += 1;
        }
        k += 1;
    }
    1
}

/// Interactive step-response simulation in browser memory: runs 120 ticks (120 ms @ 1 kHz)
/// of a 400 deg/s roll step for both `gen_000` (baseline) and `Meta v2` champion, returning
/// settled roll rate at `tick_idx` (`mode=0` baseline, `mode=1` evolved).
#[unsafe(no_mangle)]
pub extern "C" fn wasm_roll_step_probe(mode: u32, target_dps: f32, tick_idx: u32) -> f32 {
    let ticks = tick_idx.min(250);
    let mut base = BaselineRealityTwin::new();
    let mut evo = TcbTwinWrapper::new();
    let mut prev_b = [0.0f32; 3];
    let mut prev_e = [0.0f32; 3];
    let mut t = 0u32;
    while t <= ticks {
        let sp = if t >= 10 { [target_dps, 0.0, 0.0] } else { [0.0; 3] };
        let inp_b = TwinStepInput {
            tick: t as u64,
            dt_s: 0.001,
            setpoint_dps: sp,
            throttle: 0.48,
            motors: [0.48; 4],
            prev_gyro_dps: prev_b,
            vbat_v: 15.2,
            jitter_us: 1.5,
        };
        let ob = base.step(inp_b);
        prev_b = ob.pred_gyro_dps;

        let inp_e = TwinStepInput {
            prev_gyro_dps: prev_e,
            ..inp_b
        };
        let oe = evo.step(inp_e);
        prev_e = oe.pred_gyro_dps;
        t += 1;
    }
    if mode == 0 { prev_b[0] } else { prev_e[0] }
}
