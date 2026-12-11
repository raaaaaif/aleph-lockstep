# Aleph-Lockstep Architecture and Design Notes

This document records the first-principles systems architecture, microarchitectural tradeoffs, Ring-0 verification boundary, and literature grounding behind `aleph-lockstep`.

## 1. Problem Decomposition

This architecture targets two coupled engineering problems in 8 kHz cyber-physical flight simulation:

1. Execution hot path: why does `examples/betaflight-sitl` suffer backpressure at 8 kHz under `post_step`, and what changes when migrating to `pre_commit` with native callbacks?
2. Physical fidelity: once the simulation runs cleanly at 8 kHz, how does real quadcopter flight hardware diverge from Betaflight SITL, and can both live Elodin physics calibration and Ring-0 verified recursive self-improvement close that gap without overfitting or violating embedded silicon constraints?

Answering both cleanly requires strict separation between the upstream PR (`examples/betaflight-sitl/` only, zero bloat, ready for maintainer review) and this companion research repository (`aleph-lockstep`, pushing the real-firmware SHM roofline, cache-coherency proof, witness forensics, live 8 kHz reality closure, HITL protocol audit, and Dual-Axis Strict-Ville RSI to their limits).

## 2. Real Betaflight `2026.6.1` 8 kHz Execution Roofline and Cache Hierarchy

At 8,000 Hz, the total per-tick wall-clock budget is `125 µs`. Profiling Elodin's execution loop under `post_step` reveals three distinct bottlenecks:

1. Synchronous database round-trips (`post_step`): Elodin blocks the physics step on `synchronous` DB commits and pulls every inspected table back across Python (`78,002` pulls per 10 s run). Under 4x64 MiB memory contention, p95 latency hits `163.5 µs` with `24` real-time drift resets.
2. Python GIL and ctypes marshaling (`pre_commit` Python): switching to `write_behind` commits eliminates DB pulls (`0` pulls, `0` resets), yet Python execution and per-tick array marshaling still consume `151.3 µs` p95 under contention.
3. Loopback UDP syscalls (`pre_commit` Rust PR + Tier 3b): moving the bridge into a zero-allocation `cdylib` (`NativeStepHook` ABI v1) brings loaded p95 to `108.2 µs` (`117.5 µs` with inline `l4v6_001` guard). Inline ARM64 `CNTVCT_EL0` phase instrumentation proves that `42.5 µs` p50 (`99%` of hook latency) sits in kernel `sendto`/`recvfrom` UDP wakeups, while real Betaflight 8 kHz PID execution takes only `292 ns` p50 and inline `#![no_std]` `l4v6_001` takes `83 ns` p50.

### Patching Real Betaflight `2026.6.1` C Firmware for 128 B Wait-Free SHM (Tier 4a)

Rather than benchmarking a synthetic mock controller, `patches/betaflight-shm-128b-lockstep.patch` modifies real Betaflight `2026.6.1` (`sitl.c`, `target.h`, `main.c`, `scheduler.c`) to expose `--shm <path> --shm-slot <idx> --eeprom <path>`:

- Each drone owns a `512 B` (`4 x 128 B`) `#[repr(C, align(128))]` slot in `crates/lockstep-core/src/shm_proto.rs`: Line 0 (`[0..128)`) request sequence/metadata, Lines 1..2 (`[128..384)`) atomic FDM (`144 B`) plus RC (`40 B`) payload written by Elodin before a single `Ordering::Release` store, and Line 3 (`[384..512)`) response sequence and 4-motor output written exclusively by Betaflight.
- Eliminating `udpThread` and `udpRCThread`, anchoring `shmSimTimeUs = 5,000,000 + llround(ts * 1e6)`, and re-anchoring `nowCycles`/`nextTargetCycles` after `lockMainPID()` inside `scheduler.c` keeps real Betaflight arming, PID, mixer, and telemetry bit-exact (`max_z = 20.106 m`) while cutting loaded 8 kHz p95 tail `26.2x` (`163.5 -> 6.25 µs`) and reaching `156.9 kHz` (`19.6x` RT) inside full Elodin DB and `291.5 k` aggregate drone-Hz across `4` concurrent real Betaflight OS processes.

### Apple M5 Pro Cache-Coherency Hierarchy Ablation

Direct microarchitectural probing (`aleph_bench_cacheline_coherency`, `500,000` atomic RMW ops/core) distinguishes L1D line width from cross-cluster coherency granularity on Apple M5 Pro:

- `N=2` cores: `15.81 ns/op` (`8 B`), `2.72 ns/op` (`64 B`), `2.73 ns/op` (`128 B`) (`1.00x`, matching Apple M-series `64 B` L1D lines).
- `N=4` cores: `39.50 / 3.90 / 2.70 ns/op` (`1.44x` gain for `128 B` vs x86 `64 B`).
- `N=8` cores: `59.10 / 4.81 / 2.43 ns/op` (`1.98x` faster than x86 `align(64)`, `24.3x` faster than `8 B`, exposing the `128 B` cross-cluster L2/fabric coherency granule).
- In single-slot half-duplex turn-taking lockstep (`packed64` vs `disjoint128`), throughput ties (~`1.15–1.22 MHz`) because only one writer mutates the slot per half-cycle; `align(128)` pays off specifically under concurrent multi-core writers.

### Zero-Python Cranelift AOT + Real Betaflight Ceiling (Tier 4b)

Elodin's `world.export_model()` compiles the JAX physics graph via Cranelift into a standalone native object `step.o` (`_elodin_model_kernel_step`, 1,044 ARM64 instructions, zero external symbols, `400 B` state). `bench/aot-host` links `step.o` directly against real Betaflight `2026.6.1` C firmware over 128 B SHM plus inline `l4v6_001`, reaching `1.07 MHz` (`134.1x` RT) idle and `1.19 MHz` (`149.1x` RT) under `4x64 MiB` UMA contention (`total p50 = 834 ns`, `max_alt = 20.1062 m`).

## 3. Determinism Witness Forensics

Elodin's `determinism_trace` hashes hook inputs and outputs per tick into a 256-bit BLAKE3 Merkle chain. Comparing two live 64,000-tick stock Betaflight `2026.6.1` UDP runs pinpointed nondeterminism at tick `56,002` (`t = 7.00025 s`, `betaflight.motors`, byte `3`, `0x40` vs `0xc0`), caused by `udpThread` unlocking `mainLoopLock` while `udpRCThread` mutates RC concurrently (`sitl.c:104,516-562`) plus host wall-clock drift in `micros64()`.

With the single-threaded 128 B SHM patch and deterministic virtual clock, `20` independent `64,000`-tick runs of real Betaflight `2026.6.1` (`1,280,000` ticks total) produced `20/20` bit-identical 256-bit BLAKE3 witness roots (`29e0a64edb09b8a74286296ce9797c28ab8ca2d34be915b2a8f64fef754f7b78`) with `0` mismatched bytes.

## 4. Live 8 kHz Real-Betaflight SITL Reality Closure and HITL Audits

All physical telemetry is divided strictly once before any calibration or RSI search:

- Dev split (`target/decoded_dev/`): 7 physical quadcopter `.bbl` flights plus 1 Dev Swiss UZH-FPV Leica sequence.
- Blind Sealed split (`target/decoded_sealed/`): 6 unseen physical quadcopter `.bbl`/`.bfl` flights plus 1 unseen UZH-FPV 45-degree Leica sequence (`uzh_indoor_45_2`).

Replaying unstrided 1,000 Hz real airborne windows through live 8,000 Hz Elodin 6-DoF physics plus real Betaflight `2026.6.1` over 128 B SHM (`reality/close_live_sitl_reality_gap.py`) isolated two physical gaps in stock `examples/betaflight-sitl`: RC rate-curve mismatch (solved analytically by inverting Betaflight `2026.6.1` Actual rates `rate(u) = 70*u + 600*u*|u|`) and sluggish motor/yaw plant parameters (`motor_time_constant = 0.020 s`, `motor_torque_coeff = 0.012`, `Izz = 0.0040`). Calibrating just those 3 physical parameters strictly on Dev (`fpvpidlab_01`, `02`) to `(0.014 s, 0.035, [0.0022, 0.0022, 0.0030])` cut Blind Sealed live 8 kHz RMSE by `-65.1%` pure plant (`39.95 -> 13.93 deg/s`, yaw `-68.9%`, PSD `10.38 -> 8.73 dB`), achieved `r = [0.9962, 0.9658, 0.9976]` on unseen `fpvpidlab_04`, and repeated with `0.0 deg/s` drift across `84,795` live ticks.

Two hardware-in-the-loop transport layers are verified directly:

1. Betaflight MSP v1/v2 serial wire protocol (`crates/msp-hitl`): full framing with MSP v1 XOR checksum and MSP v2 CRC8-DVB-S2 (`0xD5`) over raw POSIX `openpty` (`cfmakeraw`) across `1,000` 4-frame control cycles (`4,001` frames, `0` CRC errors, `p95=64.21 µs`).
2. Stock `elodin-db v0.22.0` Impeller2 TCP client (`crates/msp-hitl`, `reality/verify_hitl_protocols.py`): evaluates upstream `elodin-db` commit `8acd386` (`RealTimeStage::next` -> `next_latest`). Server-side coalescing fixes missed wakeups when a client is awake, but during a 500 ms companion-computer stall, kernel `SO_RCVBUF` still buffers stale frames; draining the socket to the newest frame cuts peak post-stall AoI `480.9x` (`503.953 ms` to `1.048 ms`).

## 5. Immutable Ring-0 TCB and Zero-Spoiler Dual-Axis Strict-Ville RSI

The verification stack (`tcb/`) is frozen under SHA-256 `6227fd7dec8669c2fb6f686ff9b455515af093a8b6d792a25446ee0d1090153e` verified before and after evolution:

- Pure free-running waveform objective (`reality/twin_eval_lib.py`): `aleph_twin_eval_batch` zeroes `prev_gyro_dps` for every `tick > 0` (zero teacher forcing), feeds strictly causal previous-tick `jitter_us`, and scores `reality_score = 0.55*s_phys + 0.25*s_spec + 0.20*s_cyber` solely from `pred_gyro_dps[t]` (zero credit for self-reported lag scalars, zero credit for jitter passthrough).
- Multi-Rate BIBO Discretization-Invariance Gate (`tcb/silicon_gate.py`): applies pure synthetic step reversals (`+500 -> -500 -> +500 deg/s`) across `dt = 0.5, 1.0, 2.5, 4.0, 8.0 ms` (zero flight data), immediately rejecting explicit-Euler instability before any flight evaluation.
- 3-Kernel Cross-Silicon Gate (`tcb/silicon_gate.py`): compiles `#![no_std]` bare-metal ELF for `thumbv7em-none-eabihf` (STM32H747 Cortex-M7, `33,256 / 49,152 B` Flash, `32 / 2,048 B` DTCM, `0` panics, `0` host home-directory path leaks), verifies bit-exact FNV-1a parity across all three kernels (`twin_evolved = 0x468205b364337b72`, `l4v6_001 = 0x356b22ea45b7fda8`, `lockstep_simd = 0x3ecb677e099ccfc1`) on Apple M5 Pro ARM64, Unicorn Cortex-M7 Thumb-2, and live browser WASM32, cross-checks Orin NX `aarch64-unknown-linux-gnu`, and proves 5 Z3 5.5.0 SMT theorems (UNSAT).
- Axis A (32-Drone ARM64 NEON Assembly-Forensic RSI in Live Elodin): feeds live `otool -tV` disassembly back to `gpt-6-luna` under an exact `0-bit` gate across `15,872,000` bytes. Both negative controls (baro `1e-6` byte 136 and ARM64 FMA `1-ULP` byte 32 `0x7c vs 0x7d`) are rejected; the promoted NEON pair kernel eliminates `79 -> 0` scalar FP instructions, boosts 128-bit NEON density `12.9% -> 67.5%`, cuts standalone 4x64 MiB UMA latency `1.428x` (`-30.0%`), and passes strict Ville (`E_1 = 23,315.3 >= 40.0`). Wired directly into live 32-drone Elodin `pre_commit` (`aleph_batch32_ref_step` vs `aleph_batch32_neon_step`), it matches the 256-bit BLAKE3 witness root `e539392dc15812e18ddbd8cab30aa902295a7ffeb4a45057a58c07e9b73d9537` across `128,000` live drone-ticks (`33.28 MB` raw trace, `0` mismatches, `6.31M` drone-Hz offline replay) and speeds up the live Elodin 32-drone kernel `1.326x` (`337.9 -> 254.8 ns`, `12/12` paired UMA wins, `p = 0.000244`, `291,315` aggregate drone-Hz).
- Axis B (Zero-Spoiler Pure-Waveform Metacognitive RSI): strips all physics recipes and domain hints from `meta_sys`, comparing fixed `Meta v0` (`K=6` cold, Dev `0.6127`) against Loop-2 self-modified `Meta v1` (`K=6` cold, Dev `0.6721`) inside one peek-free unified CTHS ledger (`alpha_spent = 0.04375 <= 0.05`, `E_2 = 33,753.9 >= 80.0`, `E_3 = 409.4 >= 160.0`, 3/3 `strict_ville_pass = True`, zero permutation fallback). Independent physical flight-cluster testing confirms `7/7` Dev wins (`p = 0.007812`), `6/6` Blind Sealed wins (`p = 0.015625`), and `13/13` combined real quadcopter wins over `Meta v0` (`p = 0.000122`), passing `HARNESS-SHIFT` on both Blind Sealed (`1.139x`) and L5 OOD (`1.241x`).

## 6. Frontier Literature Grounding

1. C2Flight (arXiv:2610.14715): zero-copy deterministic flight-simulation lockstep and timing isolation.
2. KernelSeek (arXiv:2611.03517): hardware-trace-forensic LLM kernel optimization used to shape `meta_improver/` Loop-2 diagnostic branching and `otool -tV` Axis-A feedback.
3. Verified Learning for Compiler Optimization (arXiv:2609.27214): Alive2-style exact `0-bit` equivalence gating before accepting learned performance patches (Axis A 15.87 MB gate).
4. LITHE (arXiv:2603.07442): hardware-in-the-loop latency and microarchitectural roofline modeling for cyber-physical control.
5. Maxwait (arXiv:2601.21146): worst-case tail-latency bounding under shared-memory contention.
6. Maghsoumi et al. (arXiv:2607.18586): real-to-sim quadrotor aerodynamic and actuator-lag discrepancy profiling.
7. Statistical Generalization Martingales / SGM (arXiv:2510.10232): pure anytime-valid Ville e-processes and CTHS alpha-spending for adaptive model promotion without test-set overfitting.
8. HARNESS-SHIFT (arXiv:2612.06385): retention-ratio auditing for agent-evolved harnesses under distribution shift.
9. Willsey et al. (Nature Medicine, 2025): low-latency closed-loop real-time sensor-to-actuator timing discipline in high-rate biological and robotic loops.
