# Aleph-Lockstep Architecture and Design Notes

This document records the first-principles systems architecture, microarchitectural tradeoffs, Ring-0 verification boundary, and literature grounding behind `aleph-lockstep`.

## 1. Problem Decomposition

Daniel Driscoll posed two orthogonal engineering questions:

1. Execution hot path: why does `examples/betaflight-sitl` suffer backpressure at 8 kHz under `post_step`, and what changes when migrating to `pre_commit` with native callbacks?
2. Physical fidelity: once the simulation runs cleanly at 8 kHz, how does real quadcopter flight hardware diverge from Betaflight SITL, and can an automated improvement system close part of that gap without overfitting or breaking embedded silicon constraints?

Answering both cleanly requires strict separation between the upstream PR (`examples/betaflight-sitl/` only, zero bloat, ready for maintainer review) and this companion research repository (`aleph-lockstep`, pushing the systems roofline, witness forensics, HITL protocol audit, and Dual-Axis RSI to their limits).

## 2. 4-Tier 8 kHz Execution Roofline

At 8,000 Hz, the total per-tick wall-clock budget is `125 µs`. Profiling Elodin's execution loop under `post_step` reveals three distinct bottlenecks:

1. Synchronous database round-trips (`post_step`): Elodin blocks the physics step on `synchronous` DB commits and pulls every inspected table back across Python (`78,002` pulls per 10 s run). Under 4x64 MiB memory contention, p95 latency hits `163.5 µs` with `24` real-time drift resets.
2. Python GIL and ctypes marshaling (`pre_commit` Python): switching to `write_behind` commits eliminates DB pulls (`0` pulls, `0` resets), yet Python execution and per-tick array marshaling still consume `151.3 µs` p95 under contention.
3. Loopback UDP syscalls (`pre_commit` Rust PR + Tier 3b): moving the bridge into a zero-allocation `cdylib` (`NativeStepHook` ABI v1) brings loaded p95 to `108.2 µs` (`117.5 µs` with inline `l4v6_001` guard). Inline ARM64 `CNTVCT_EL0` phase instrumentation proves that `42.5 µs` p50 (`99%` of hook latency) sits in kernel `sendto`/`recvfrom` UDP wakeups, while the inline `#![no_std]` MEKF + freshness guard consumes only `42 ns` to `226 ns`.

### Cache-Line Disjoint 128 B Wait-Free Shared Memory (Tier 4a)

Apple Silicon (`M`-series) and ARMv9 server cores manage cache coherency on `128 B` lines (a superset of `64 B` x86-64 / Cortex-A78AE lines, meaning `128 B` alignment prevents false sharing on both Apple Silicon and Jetson Orin NX). In `crates/lockstep-core/src/shm_proto.rs`, each drone owns a `512 B` (`4 x 128 B`) `#[repr(C, align(128))]` slot:

- Line 0 (`[0..128)`): Request header (`req_seq: AtomicU64`, `tick`, `dt_s`, `flags`) written exclusively by the Elodin host.
- Lines 1..2 (`[128..384)`): Request payload packing FDM (`144 B`) and RC (`40 B`) atomically together before a single `Ordering::Release` store to `req_seq`.
- Line 3 (`[384..512)`): Response (`resp_seq: AtomicU64`, `motors: [f32; 4]`, `guard_flags`, `worker_ns`) written exclusively by the flight-controller worker process (`crates/lockstep-fc-worker`).

Because writer ownership never crosses a `128 B` line boundary (formally proved UNSAT by Z3 Theorem 1 in `tcb/silicon_gate.py`), host and worker spin-poll without cache-line ping-pong. IPC p50 drops `290x` from `42.5 µs` (UDP) to `125 ns` (SHM), cutting loaded 8 kHz p95 tail `25.2x` (`163.5 µs -> 6.50 µs`) and reaching `256.1 kHz` (`32.0x` RT) inside full Elodin DB and `467.7 k` aggregate drone-Hz for 8 parallel drones.

### Zero-Python Cranelift AOT Ceiling (Tier 4b)

Elodin's `world.export_model()` compiles the JAX physics graph via Cranelift into a standalone native object `step.o` (`_elodin_model_kernel_step`, 1,044 ARM64 instructions, zero external symbols, `400 B` state buffer). `bench/aot-host` links `step.o` directly in Rust with `aleph_shm_lockstep_step` and `l4v6_001`, reaching `2.32 MHz` idle and `2.44 MHz` loaded (`304.5x` real time, `292 ns` median total tick).

## 3. Determinism Witness Forensics

Elodin's `determinism_trace` hashes hook inputs and outputs per tick into a 256-bit BLAKE3 Merkle chain. Comparing two live 64,000-tick Betaflight `2026.6.1` UDP runs pinpointed non-determinism at tick `56,002` (`t = 7.00025 s`, `betaflight.motors`, byte `3`, `0x40` vs `0xc0`). Inspecting Betaflight's simulator platform code (`betaflight/src/platform/SIMULATOR/sitl.c:104,516-562`) explains the exact mechanism: `udpThread` (port `9003`) unlocks `mainLoopLock` on FDM receipt while `udpRCThread` (port `9004`) mutates RC channels concurrently with no happens-before fence across the two sockets.

Publishing FDM and RC together under one `Release` fence in Wait-Free 128 B SHM eliminates the cross-thread socket race entirely, producing `20/20` bit-identical 256-bit BLAKE3 witness roots (`a36025bc490bf73e...`) across `160,000` ticks.

## 4. Real-Drone Telemetry, HITL Wire Audit, and `elodin-db` Commit `8acd386`

All physical telemetry is divided strictly once before any RSI search:

- Dev split (`target/decoded_dev/`): 7 physical quadcopter `.bbl` flights plus 1 Dev Swiss UZH-FPV Leica sequence.
- Blind Sealed split (`target/decoded_sealed/`): 6 unseen physical quadcopter `.bbl`/`.bfl` flights (including 1,831 deg/s freestyle and real flight-controller freeze/SD-gap logs) plus 1 unseen UZH-FPV 45-degree Leica sequence (`uzh_indoor_45_2`).

Two hardware-in-the-loop transport layers are tested directly:

1. Betaflight MSP v1/v2 serial wire protocol (`crates/msp-hitl`): full framing with MSP v1 XOR checksum and MSP v2 CRC8-DVB-S2 (`0xD5` polynomial) exercised over raw POSIX `openpty` (`cfmakeraw`) across `1,000` 4-frame control cycles (`4,001` frames, `0` CRC errors, `p95=64.21 µs`).
2. Stock `elodin-db v0.22.0` Impeller2 TCP client (`crates/msp-hitl`, `reality/verify_hitl_protocols.py`): evaluates Daniel Driscoll's Dec 8, 2026 commit `8acd386` (`RealTimeStage::next` switching to `next_latest`). Server-side coalescing fixes missed wakeups when a client is awake, but during a 500 ms companion-computer stall, TCP `SO_RCVBUF` still buffers stale frames. Draining the socket to the newest frame cuts peak post-stall Age-of-Information `480.9x` (`503.953 ms` to `1.048 ms`).

## 5. Immutable Ring-0 TCB and Dual-Axis Witness-Grounded RSI

To avoid reward hacking, data leakage, or self-certification, the verification stack (`tcb/`) is frozen under a SHA-256 tamper seal (`04031b4618aec621af0d09eaa39c377122098ef79db2282b9a17d30d2ccc64af`) verified at campaign start and end:

- Zero teacher forcing: `aleph_twin_eval_batch` in `crates/lockstep-hook` zeroes `prev_gyro_dps` for every `tick > 0`, forcing strict closed-loop free-running rollout over full multi-second physical flights.
- Cross-silicon gate (`tcb/silicon_gate.py`): every promoted candidate must compile `#![no_std]` `#![forbid(unsafe_code)]` for `thumbv7em-none-eabihf` (STM32H747 Cortex-M7, `<= 32 KiB` Flash, `<= 2,048 B` DTCM, `0` panic/unwind symbols, `0` host home-directory path leaks), match ARM64 FNV-1a hashes bit-for-bit inside Unicorn Thumb-2 emulation, cross-check for Orin NX `aarch64-unknown-linux-gnu`, and pass 4 Z3 5.5.0 SMT theorems (UNSAT).
- Axis A (0-bit Witness Systems RSI): combines BLAKE3 equivalence checking across `2,080,000` wire bytes with paired 4x64 MiB UMA microbenchmarking (`64x` batched `CNTVCT_EL0` brackets). An adversarial `1e-6` baro perturbation is rejected at tick `0`, byte `136`; the promoted `sys_cand_1` cuts UMA p99 by `16.6%` (`9.90 -> 8.26 ns`) with `0` bit differences.
- Axis B (Matched-Budget Metacognitive RSI): compares a fixed improver (`Meta v0`, `K=4` cold) against self-modified improvers (`Meta v1` rejected at `0.4894`, `Meta v2` promoted at `0.6600`, `K=4` cold from `gen_000`) certified via a Sequential Generalization Martingale CTHS ledger (`alpha_spent=0.0375 <= 0.05`, passing both `Champion > gen_000` at `p=6.10e-5` and `Self-Mod Meta v2 > Fixed Meta v0` at `p=8.54e-4`).

### Known Limitation and Next Step

Single-shot Blind Sealed evaluation exposed an instructive physical limitation: the `56 B` 2nd-order model discovered by `Meta v2` uses explicit-Euler integration (`omega_n * dt`), which improves 4/6 unseen `.bbl` flights (up to `-46.7%` RMSE) and UZH-FPV Leica (`+0.0941`) but overshoots on 2 lower-rate / step-fault Sealed logs (`dt > 2.5 ms`), dropping `HARNESS-SHIFT` sealed retention to `0.523x`. Adopting unconditionally stable Tustin bilinear discretization inside `twin_evolved.rs` is the clear next engineering step.

## 6. Frontier Literature Grounding

1. C2Flight (arXiv:2610.14715): zero-copy deterministic flight-simulation lockstep and timing isolation.
2. KernelSeek (arXiv:2611.03517): hardware-trace-forensic LLM kernel optimization used to shape `meta_improver/` Loop-2 diagnostic prompts.
3. Verified Learning for Compiler Optimization (arXiv:2609.27214): Alive2-style exact equivalence gating before accepting learned performance patches (Axis A BLAKE3 gate).
4. LITHE (arXiv:2603.07442): hardware-in-the-loop latency and microarchitectural roofline modeling for cyber-physical control.
5. Maxwait (arXiv:2601.21146): worst-case tail-latency bounding under shared-memory contention.
6. Maghsoumi et al. (arXiv:2607.18586): real-to-sim quadrotor aerodynamic and actuator-lag discrepancy profiling.
7. Statistical Generalization Martingales / SGM (arXiv:2510.10232): anytime-valid e-values and CTHS alpha-spending for adaptive model promotion without test-set overfitting.
8. HARNESS-SHIFT (arXiv:2612.06385): retention-ratio auditing for agent-evolved harnesses under distribution shift.
9. Willsey et al. (Nature Medicine, 2025): low-latency closed-loop real-time sensor-to-actuator timing discipline in high-rate biological and robotic loops.
