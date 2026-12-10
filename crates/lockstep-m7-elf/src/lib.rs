//! Bare-metal ARM Cortex-M7 (`thumbv7em-none-eabihf`, STM32H747) ELF wrapper for `lockstep-core`.
//! Exports live Unicorn-executable entry points verifying bit-exact Thumb-2 + FPv5-D16 parity
//! across `l4v6_001`, `TcbTwinWrapper`, and `fast_marshal`.

#![no_std]
#![deny(clippy::unwrap_used)]
#![deny(clippy::expect_used)]

use core::panic::PanicInfo;
use lockstep_core::aleph_l4v6::run_canonical_selftest_hash;
use lockstep_core::fast_marshal::{
    FDM_SIZE, pack_fdm_fast, reference_pack_fdm,
};
use lockstep_core::twin_types::TcbTwinWrapper;

#[panic_handler]
fn m7_panic_halt(_info: &PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

/// Bit-exact `aleph-godel` `l4v6_001` 2,000-tick cross-silicon digest (`0x356b22ea45b7fda8`).
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn lockstep_m7_l4v6_hash() -> u64 {
    run_canonical_selftest_hash()
}

/// Bit-exact `TcbTwinWrapper` (`EvolvedRealityTwin`) 2,000-tick cross-silicon digest.
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn lockstep_m7_twin_hash() -> u64 {
    TcbTwinWrapper::canonical_selftest_digest()
}

/// Bit-exact `lockstep-simd` 32-drone 6-DoF batch kernel digest (`ARM64 NEON == Cortex-M7 == WASM32`).
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn lockstep_m7_simd_hash() -> u64 {
    let (h, exact) = lockstep_simd::canonical_batch_selftest_digest(true);
    if exact { h } else { 0 }
}

/// Verify `pack_fdm_fast` matches `reference_pack_fdm` bit-for-bit on Cortex-M7 (returns 1 if exact, 0 else).
#[inline(never)]
#[unsafe(no_mangle)]
pub extern "C" fn lockstep_m7_marshal_exact() -> u32 {
    let mut a = [0u8; FDM_SIZE];
    let mut b = [0u8; FDM_SIZE];
    let mut exact = 1u32;
    let mut k = 0u32;
    while k < 32 {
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
                exact = 0;
            }
            i += 1;
        }
        k += 1;
    }
    exact
}
