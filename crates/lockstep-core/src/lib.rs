//! `#![no_std]` zero-heap core for `aleph-lockstep`.
//!
//! Unifies:
//! 1. Wire-exact Betaflight SITL FDM/RC/Servo codecs + mutable fast-marshal kernel (`fast_marshal`)
//! 2. 128-byte cache-line-aligned wait-free shared-memory lockstep protocol (`shm_proto`)
//! 3. Bit-exact dual-SGM-certified Aleph `l4v6_001` flight safety + MEKF kernel (`aleph_l4v6`)
//! 4. `#![no_std]` Sim-to-Real Execution & Residual Dynamics Twin (`twin_types`, `twin_baseline`, `twin_evolved`)

#![no_std]
#![cfg_attr(not(test), forbid(unsafe_code))]
#![deny(clippy::unwrap_used)]
#![deny(clippy::expect_used)]
#![deny(clippy::panic)]

#[cfg(test)]
extern crate std;

pub mod aleph_l4v6;
pub mod fast_marshal;
#[cfg(target_has_atomic = "64")]
pub mod shm_proto;
pub mod twin_baseline;
pub mod twin_evolved;
pub mod twin_types;

pub use aleph_l4v6::{baseline_gen0, clock, types};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l4v6_selftest_matches_aleph_godel_digest() {
        assert_eq!(
            aleph_l4v6::run_canonical_selftest_hash(),
            0x356b_22ea_45b7_fda8
        );
    }

    #[test]
    fn shm_slot_layout_128b_aligned_512b_size() {
        assert_eq!(core::mem::align_of::<shm_proto::ShmLockstepSlot>(), 128);
        assert_eq!(core::mem::size_of::<shm_proto::ShmLockstepSlot>(), 512);
    }

    #[test]
    fn fast_marshal_matches_reference_bit_for_bit() {
        let mut fast = [0u8; fast_marshal::FDM_SIZE];
        let mut refr = [0u8; fast_marshal::FDM_SIZE];
        fast_marshal::pack_fdm_fast(
            1.25,
            [0.3, -0.4, 9.81],
            [0.12, -0.34, 0.56],
            [0.01, -0.02, 0.03, 0.999, 1.0, -2.0, 3.5],
            [0.1, 0.2, 0.3, 1.5, -0.5, 0.25],
            &mut fast,
        );
        fast_marshal::reference_pack_fdm(
            1.25,
            [0.3, -0.4, 9.81],
            [0.12, -0.34, 0.56],
            [0.01, -0.02, 0.03, 0.999, 1.0, -2.0, 3.5],
            [0.1, 0.2, 0.3, 1.5, -0.5, 0.25],
            &mut refr,
        );
        assert_eq!(fast, refr);
    }

    #[test]
    fn twin_selftest_is_deterministic_and_bounded() {
        let h1 = twin_types::TcbTwinWrapper::canonical_selftest_digest();
        let h2 = twin_types::TcbTwinWrapper::canonical_selftest_digest();
        assert_eq!(h1, h2);
        assert_ne!(h1, 0);
        assert!(twin_types::TcbTwinWrapper::struct_bytes() <= twin_types::MAX_TWIN_STRUCT_BYTES);
    }
}
