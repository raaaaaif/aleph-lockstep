//! 128-byte cache-line-aligned Wait-Free Shared-Memory Lockstep Protocol (`#![no_std]`).
//!
//! Designed explicitly for Apple Silicon M-series (128 B L1/L2 cache lines) and
//! NVIDIA Jetson Orin NX ARM Cortex-A78AE (64 B cache lines, naturally aligned inside 128 B).
//!
//! Separating `req_seq` (Line 0), atomic `FDM+RC` payload (Lines 1-2), and `resp_seq + servo`
//! (Line 3) eliminates MESI/MOESI false sharing AND eliminates Betaflight's `udpThread`/`udpRCThread`
//! completion race by publishing FDM and RC under a single Release fence.

use core::sync::atomic::AtomicU64;

use crate::fast_marshal::{FDM_SIZE, RC_SIZE, SERVO_SIZE};

pub const SHM_MAGIC: u64 = 0x414C_4550_484C_5331; // "ALEPHLS1"
pub const SHM_CACHELINE_BYTES: usize = 128;
pub const SHM_SLOT_BYTES: usize = 512;
pub const SHM_PACKED64_BYTES: usize = 256;

/// Line 0: Producer-owned request sequence & shutdown flag (128 bytes).
#[repr(C, align(128))]
pub struct ReqHeader {
    pub magic: AtomicU64,
    pub req_seq: AtomicU64,
    pub shutdown: AtomicU64,
    pub sim_tick: AtomicU64,
    pub sim_tx_cntvct: AtomicU64,
    pub _pad: [u8; 88],
}

/// Lines 1-2: Atomic bundled FDM (144 B) + RC (40 B) payload (256 bytes = 2 cache lines).
#[repr(C, align(128))]
pub struct ReqPayload {
    pub fdm: [u8; FDM_SIZE],
    pub rc: [u8; RC_SIZE],
    pub _pad: [u8; 256 - FDM_SIZE - RC_SIZE],
}

/// Line 3: Consumer-owned response sequence + normalized `<4f` servo reply + FC cycle timer (128 bytes).
#[repr(C, align(128))]
pub struct RespBlock {
    pub resp_seq: AtomicU64,
    pub fc_compute_cntvct: AtomicU64,
    pub fc_rx_cntvct: AtomicU64,
    pub servo: [u8; SERVO_SIZE],
    pub _pad: [u8; 88],
}

/// Complete 512-byte (4 x 128 B cache lines) wait-free lockstep slot for one drone.
#[repr(C, align(128))]
pub struct ShmLockstepSlot {
    pub req_hdr: ReqHeader,
    pub payload: ReqPayload,
    pub resp: RespBlock,
}

/// Packed 64 B false-sharing control layout (`256 B`): places host `req_seq` (off 8)
/// and Betaflight `resp_seq` + `servo` (off 32..64) in the SAME 128 B Apple Silicon cache line.
#[repr(C, align(64))]
pub struct Packed64Slot {
    pub magic: AtomicU64,
    pub req_seq: AtomicU64,
    pub shutdown: AtomicU64,
    pub sim_tick: AtomicU64,
    pub resp_seq: AtomicU64,
    pub fc_compute_cntvct: AtomicU64,
    pub servo: [u8; SERVO_SIZE],
    pub fdm: [u8; FDM_SIZE],
    pub rc: [u8; RC_SIZE],
    pub _pad: [u8; 8],
}

const _: () = assert!(core::mem::align_of::<ShmLockstepSlot>() == SHM_CACHELINE_BYTES);
const _: () = assert!(core::mem::size_of::<ShmLockstepSlot>() == SHM_SLOT_BYTES);
const _: () = assert!(core::mem::size_of::<ReqHeader>() == 128);
const _: () = assert!(core::mem::size_of::<ReqPayload>() == 256);
const _: () = assert!(core::mem::size_of::<RespBlock>() == 128);
const _: () = assert!(core::mem::align_of::<Packed64Slot>() == 64);
const _: () = assert!(core::mem::size_of::<Packed64Slot>() == SHM_PACKED64_BYTES);
