# Aleph-Lockstep

Direct engineering follow-up to Daniel Driscoll's two technical prompts on `betaflight-sitl` (migrating the 8 kHz lockstep bridge from Python `post_step` to native `pre_commit` with before-and-after loaded timing, and measuring plus closing how real physical quadcopters diverge from simulation).

This repository holds the companion measurement suite, real Betaflight `2026.6.1` 128 B wait-free shared-memory C patch and microarchitectural roofline, BLAKE3 determinism forensics, live 8 kHz real-drone reality closure, HITL wire protocol verification, Ring-0 verified Dual-Axis RSI campaign (ARM64 NEON assembly forensics plus strict-Ville metacognitive RSI), and local 3-kernel Rust-WASM instrumentation observatory. The standalone upstream PR (`feat/betaflight-sitl-pre-commit`, touching only `examples/betaflight-sitl/`) lives in a separate local git worktree off `elodin-sys/elodin` `HEAD 40be345` with its ready-to-paste PR writeup in [PR_DESCRIPTION.md](PR_DESCRIPTION.md).

## 1. Upstream `betaflight-sitl` `pre_commit` Migration Results

The upstream PR migrates `examples/betaflight-sitl` from single-threaded Python `post_step` (synchronous DB commit plus `78,002` DB pulls per 10 s run) to Elodin's `pre_commit` pipeline with a zero-allocation Rust `NativeStepHook` (`examples/betaflight-sitl/hook/`), `write_behind` commits (`0` DB pulls), BLAKE3 determinism witnesses, and offline hook replay. All 549 pytest tests and the live Package E `RACE_GUIDANCE=truth RACE_COURSE=single` 360,000-tick race flight (`rms=0.070990 m < 0.300 m`) pass.

Every row below runs live Betaflight `2026.6.1` for 10.0 s (80,000 ticks at 8 kHz; 78,000 steady-state ticks after 2,000-tick warmup) on Apple M5 Pro (`128 B` cross-cluster coherency granule, `125 µs` tick budget). Loaded runs execute under 4 concurrent `64 MiB` UMA memory-bandwidth aggressors.

| Mode | Commits | DB Pulls | Idle RT p50 / p95 (µs) | Loaded RT p50 / p95 (µs) | Loaded Resets | Unpaced Throughput |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `post-step` (Python) | `synchronous` | 78,002 | 54.4 / 158.1 | 99.8 / 163.5 (max 2,162) | 24 | 15.0 kHz (1.88x) |
| `pre-commit` (Python) | `write_behind` | 0 | 51.3 / 141.4 | 92.9 / 151.3 (max 854) | 0 | 8.2 kHz (1.02x) |
| `pre-commit` (Rust PR) | `write_behind` | 0 | 30.3 / 91.2 | 56.0 / 108.2 (max 1,041) | 2 | 19.3 kHz (2.41x) |

Moving out of the Python `post_step` path drops loaded p95 latency from `163.5 µs` (over the `125 µs` 8 kHz deadline) down to `108.2 µs` (`-33.8%` p95, `-51.8%` max tail) and increases unpaced CI throughput by `+28.4%`.

## 2. Real Betaflight `2026.6.1` 128 B Wait-Free SHM Roofline and Apple M5 Pro Cache Hierarchy

To measure where the remaining `56 µs` goes after leaving Python, I instrumented every hook phase with inline ARM64 `CNTVCT_EL0` timestamps (`crates/lockstep-hook`), patched real Betaflight `2026.6.1` C firmware (`patches/betaflight-shm-128b-lockstep.patch`, single-threaded zero-syscall `Acquire`/`Release` SHM plus deterministic virtual clock anchored at `5,000,000 µs + llround(ts * 1e6)`), and linked Elodin's Cranelift-exported `step.o` (`_elodin_model_kernel_step`, 1,044 ARM64 instructions, zero external runtime calls, `400 B` state) directly against the real firmware binary (`bench/aot-host`).

| Tier (Real Betaflight `2026.6.1` C Firmware) | Commits | Loaded 4x64 MiB RT p50 / p95 (µs) | Loaded Resets | Unpaced Ceiling | Firmware `max_z` |
| --- | --- | ---: | ---: | ---: | ---: |
| T1: `post-step` (Python UDP) | `synchronous` | 99.8 / 163.5 | 24 | 15.0 kHz (1.9x) | verified |
| T3a: `pre-commit` (Rust UDP PR) | `write_behind` | 56.0 / 108.2 | 2 | 19.3 kHz (2.4x) | verified |
| T3b: Rust UDP + inline `l4v6_001` | `write_behind` | 59.8 / 117.5 | 0 | 18.9 kHz (2.4x) | verified |
| T4a: Real BF C 128 B SHM + inline `l4v6_001` | `write_behind` | 1.63 / 6.25 | 0 | 156.9 kHz (19.6x) | 20.106 m |
| T4a-4D: 4x Real BF C Processes (1 World) | `write_behind` | n/a (AFAP) | 0 | 291.5 k drone-Hz (36.4x) | 20.106 m x4 |
| T4b: Cranelift AOT `step.o` + Real BF C (Loaded) | `no-db-aot` | 0.834 / 1.000 (AFAP) | 0 | 1.19 MHz (149.1x) | 20.1062 m |

Key microarchitectural findings from `evidence/real_bf_shm_roofline.json` and `evidence/roofline_8khz.json`:

- Over `99%` of native UDP hook time (`42.5 µs` p50) is kernel loopback UDP IPC, while real Betaflight `2026.6.1` 8 kHz gyro filtering, PID, and mixer execute in `292 ns` p50 and inline `#![no_std]` `l4v6_001` runs in `83 ns` p50.
- Patching real Betaflight C for 128 B wait-free SHM cuts loaded 8 kHz p95 tail by `26.2x` vs Python `post-step` (`163.5 µs` to `6.25 µs`) and `17.3x` vs the Rust UDP PR (`108.2 µs` to `6.25 µs`) with `0` resets and `0` DB pulls.
- Linking Cranelift AOT `step.o` directly against real Betaflight `2026.6.1` C firmware reaches `1.07 MHz` (`134.1x` RT) idle and `1.19 MHz` (`149.1x` RT) under `4x64 MiB` UMA contention (`total p50 = 834 ns`: `125 ns` Cranelift physics, `292 ns` real Betaflight PID, `83 ns` inline `l4v6_001`).
- Apple M5 Pro hardware cache-coherency probe (`aleph_bench_cacheline_coherency`, 500,000 atomic RMW ops/core): `N=2` cores `15.81 ns` (`8 B`) vs `2.72 ns` (`64 B`) vs `2.73 ns` (`128 B`) (`1.00x`, proving a `64 B` L1D line); `N=4` cores `39.50 / 3.90 / 2.70 ns` (`1.44x`); `N=8` cores `59.10 / 4.81 / 2.43 ns` (`1.98x` faster than x86 `align(64)`, `24.3x` faster than `8 B`, proving Apple M5 Pro's `128 B` cross-cluster L2/fabric granule). Single-slot half-duplex lockstep shows no penalty between `packed64` and `disjoint128` because only one writer owns the slot per half-cycle.

![Real Betaflight 8 kHz Roofline and M5 Pro Cache Hierarchy](docs/media/bench_8khz_roofline.png)

## 3. BLAKE3 Determinism Forensics: Pinpointing and Eliminating Betaflight's Upstream Race

Running Elodin's 256-bit BLAKE3 witness recorder across two live 64,000-tick stock Betaflight `2026.6.1` UDP flights pinpointed a real upstream concurrency race to the exact byte (`evidence/witness_race_vs_shm.json`):

- First divergence: tick `56,002` (`t = 7.00025 s`, immediately after the `t = 7.0 s` throttle step), stage `after_hook:0`, hook `aleph_udp_guard_step`, channel `betaflight.motors`, byte `3` (`0x40` vs `0xc0`).
- Upstream root cause: `betaflight/src/platform/SIMULATOR/sitl.c:104,516-562` plus `micros64()` wall-clock drift (`sitl.c:694-716`). `udpThread` (port `9003`) unlocks `mainLoopLock` on FDM receipt while `udpRCThread` (port `9004`) mutates RC state asynchronously with no happens-before barrier.
- Real Betaflight `2026.6.1` 128 B SHM fix (`patches/betaflight-shm-128b-lockstep.patch`): unifying FDM (`144 B`) and RC (`40 B`) on the main scheduler thread under a single `Acquire`/`Release` fence with deterministic virtual time eliminates both sources of nondeterminism. Across `20` independent `64,000`-tick live runs (`1,280,000` real Betaflight ticks total), all `20/20` runs produced the identical 256-bit BLAKE3 witness root `29e0a64edb09b8a74286296ce9797c28ab8ca2d34be915b2a8f64fef754f7b78` with `0` mismatched bytes (`90.96x` offline raw hook replay across `4,160,000` wire bytes).

## 4. Live 8 kHz Real-Betaflight SITL Reality Closure, HITL Protocols, and Elodin Foundry

To answer Daniel's Discord prompt on comparing real quadcopters against simulation and closing the live gap, I separated all 13 real physical quadcopter Betaflight blackbox logs (`.bbl`/`.bfl`) plus the Swiss UZH-FPV Leica laser-tracked real drone dataset into a strict Dev split (7 `.bbl` + 1 Dev UZH-FPV) and a single-shot Blind Sealed split (6 `.bbl`/`.bfl` + 1 Sealed UZH-FPV 45-degree flight `uzh_indoor_45_2`).

1. Live 8,000 Hz Real-Betaflight SITL closed-loop reality closure (`reality/close_live_sitl_reality_gap.py`, `evidence/live_sitl_reality_closure.json`): replayed unstrided 1,000 Hz airborne windows from 4 real 5-inch Betaflight 4.5.2 freestyle flights directly through live 8 kHz Elodin 6-DoF physics plus real Betaflight `2026.6.1` over 128 B SHM (`~179 kHz = 22x` real time). Calibrating just 3 physical `DroneConfig` parameters strictly on Dev (`fpvpidlab_01`, `02`: `motor_time_constant: 0.020 -> 0.014 s`, `motor_torque_coeff: 0.012 -> 0.035`, `inertia_diagonal: [0.0025, 0.0025, 0.0040] -> [0.0022, 0.0022, 0.0030]`) plus the closed-form Betaflight `ACTUAL` rate inverse `u = sign(sp) * (-70 + sqrt(4900 + 2400*|sp|)) / 1200` and evaluating single-shot blind on unseen `fpvpidlab_03` and `fpvpidlab_04`:

| Live 8 kHz Split (Unstrided 1 kHz Real Quads) | Stock Raw RC RMSE | Stock Rate-Matched RMSE | Calib 5-in Live SITL RMSE | Pure Plant Cut | Pure Yaw Cut | Spectral PSD Gap |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev (`fpvpidlab_01`, `02`) | 17.77 deg/s | 10.10 deg/s | 8.28 deg/s | -18.1% | -38.0% | 10.12 -> 9.57 dB |
| Blind Sealed (`fpvpidlab_03`, `04`) | 34.38 deg/s | 39.95 deg/s | 13.93 deg/s | -65.1% | -68.9% | 10.38 -> 8.73 dB |
| Blind Sealed `fpvpidlab_04` Detail | 23.15 deg/s | 23.17 deg/s | 10.56 deg/s | -54.4% | -63.1% | r = [0.996, 0.966, 0.998] |

Repeating Blind Sealed `bf_2026_fpvpidlab_04` twice across `84,795` live 8 kHz ticks produced `0.0 deg/s` max sample difference.

2. Betaflight MSP v1/v2 POSIX PTY HITL (`crates/msp-hitl`, `evidence/hitl_protocol_audit.json`): executed `1,000` 4-frame control cycles (`2,000` MSP v1 XOR frames + `2,001` MSP v2 CRC8-DVB-S2 `0xD5` frames) across raw `cfmakeraw` `openpty` serial descriptors with `0` CRC/framing errors, `p50=27.50 µs`, `p95=64.21 µs`.
3. Live stock `elodin-db v0.22.0` Impeller2 TCP stall audit (`evidence/hitl_protocol_audit.json`): evaluates Daniel Driscoll's Dec 8, 2026 upstream commit `8acd386` (`libs/db/src/vtable_stream.rs`, `RealTimeStage::next` -> `next_latest`). While `8acd386` fixes server-side wakeups, a stalled TCP subscriber still buffers stale Impeller2 packets in kernel `SO_RCVBUF`. Under a 500 ms stall, `stock_fifo` hit `503.953 ms` peak post-stall AoI (`1,151` stale frames over 10 ms), while `drain_latest` cut peak AoI to `1.048 ms` (`480.9x` reduction, `516` stale frames skipped, `0` stale processed).
4. Elodin Foundry verification (`evidence/foundry_precommit_audit.json`): ran Elodin Foundry's `compile_simulation_ontology` and `verify_run` against an 80,000-tick `pre_commit` DB, passing `5/5` invariants (`27` exported Parquet tables, `80,001` rows, quaternion unit norm error `3.33e-16`, altitude corridor `[0.0, 2.611 m]`, evidence SHA `3628e326b1410671...`).

![Live 8 kHz Reality Closure, Witness Forensics, and 14-Flight Audit](docs/media/bench_witness_and_reality.png)

![Native Apple Metal Elodin 3D Overlay](docs/media/elodin_native_3d_overlay.png)

## 5. Immutable Ring-0 TCB and Dual-Axis Strict-Ville RSI

All recursive self-improvement campaigns ran under an immutable Ring-0 Trusted Computing Base (`tcb/`, SHA-256 `bc5553ab479c5efc93a464a021f473e405624624d6c793e576e9d82228ba650c`, tamper seal verified identical start == end) using `19` live `gpt-6-luna` calls (`$0.0490` total spend across both axes). All 3 hypotheses are certified inside one unified SGM Confirm-Then-Halve Spending (CTHS) ledger (`alpha_global=0.05`, `alpha_spent=0.04375 <= 0.05`) enforcing pure anytime-valid Ville's inequality (`E >= 1/alpha_j`, zero permutation fallback).

### Axis A: 32-Drone ARM64 NEON SIMD Assembly-Forensic RSI (`crates/lockstep-simd`)

A 32-drone 6-DoF batch sensor/physics/marshal kernel (`7,936 B/tick`, `15,872,000` bytes verified `0-bit` IEEE-754 exact across `2,000` ticks) is evolved with live `otool -tV` ARM64 disassembly forensics fed back on every candidate (`scripts/run_axis_a_simd_rsi.py`, `evidence/axis_a_neon_simd_rsi.json`):

- Adversarial negative control 1 (ISA baro lapse `12.0 -> 12.000001`): rejected at tick `0`, drone `0`, byte `136` (`0x48` vs `0xba`).
- Adversarial negative control 2 (ARM64 fused FMA 1-ULP drift on `GRAVITY_MPS2`): rejected at tick `0`, drone `3`, byte `32` (`0x7c` vs `0x7d`, 1 LSB).
- Champion (`simd_gen1_neon_pair_exact`): paired 2-wide ARM64 NEON (`vsqrtq_f64`, `vdivq_f64`, `vmulq_f64`, `vaddq_f64`, `vsubq_f64`, `vcvt_f64_f32`, 128-bit `str q5` RC tail, `#![no_std]` portable fallback for Cortex-M7 and WASM32). Real `otool -tV` disassembly shows Scalar FP instructions drop `79 -> 0` (`100%` eliminated), 128-bit NEON SIMD instructions rise `22 (12.9%) -> 156 (67.5%)`, NEON ALU rises `12 -> 119` (`9.9x`), `0 B` stack frame, and 4x64 MiB UMA batch latency drops `267.56 -> 187.33 ns` (`1.428x`, `-30.0%`).
- Unified CTHS Hypothesis 1 (`alpha_1=0.025`, threshold `40.0`, `N=24` paired UMA trials): `E_1 = 23,315.32 >= 40.0`, `p = 0.0001`, `t = 11.505`, `strict_ville_pass = True`.

### Axis B: Matched-Budget Metacognitive Sim-to-Real RSI (`twin_evolved.rs` + `meta_improver/`)

All twin rollouts run strictly free-running (zero teacher forcing inside Rust `aleph_twin_eval_batch`) and must pass a pure synthetic Ring-0 Multi-Rate BIBO step-reversal gate across `dt = 0.5, 1.0, 2.5, 4.0, 8.0 ms` (which rejects explicit-Euler blowup without touching any flight data). Both arms start cold from `gen_000` with matched budget `K=6` on `N=28` non-overlapping Dev quarter windows (7 flights x 4 quarters):

| Arm / Candidate | Dev Mean (7 BBL) | Dev PSD Gap | Dev Lag Err | Blind Sealed 6 BBL | Blind Sealed RMSE | Blind Sealed Leica | L5 OOD 2.5x Jitter |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `gen_000` (Stock SITL) | 0.5110 | 33.54 dB | 7.43 ms | 0.4016 | 43.4 deg/s | 0.4832 | 0.4773 |
| Fixed `Meta v0` (`K=6` cold) | 0.6846 | 19.82 dB | 2.71 ms | 0.6415 | 23.1 deg/s | 0.5825 | 0.7279 |
| Self-Mod `Meta v1` (`K=6` cold) | 0.7464 | 10.52 dB | 1.55 ms | 0.7156 | 18.4 deg/s | 0.5963 | 0.7892 |

Certification and single-shot Blind Sealed generalization (`evidence/dual_axis_rsi_campaign.json`, `evidence/sealed_reality_eval.json`, `evidence/l5_ood_eval.json`):

- Unified CTHS Hypothesis 2 (`Meta v1 > gen_000`, `alpha_2=0.0125`, threshold `80.0`, `N=28` Dev windows): `E_2 = 23,586.29 >= 80.0`, `delta = +0.2264`, `p = 0.0001`, `strict_ville_pass = True`.
- Unified CTHS Hypothesis 3 (`Self-Mod Meta v1 > Fixed Meta v0`, `alpha_3=0.00625`, threshold `160.0`, `N=28` Dev windows): `E_3 = 331.30 >= 160.0`, `delta = +0.0548`, `p = 0.0001`, `strict_ville_pass = True`.
- What Loop-2 discovered: rewriting `meta_improver/diagnose.py` and `propose_patch.py` from raw Dev per-flight telemetry moved the agent to a `48 B` unconditionally BIBO-stable exact-exponential `#![no_std]` twin (`tau_rate = 1.5 ms`, `tau_washout = 4.0 ms`) coupling Betaflight quad-X differential motor torque plus zero-DC high-pass washout (`14 * motor_diff + 36 * washout`), `dt`-curvature phase lag, and exact `jitter_us` execution timing (`W1 = 0.0 µs`).
- Single-shot Blind Sealed transfer: all `6/6` unseen physical quadcopters plus unseen Swiss UZH-FPV Leica 45-degree improved (`fpvpidlab_03 +0.301`, `fpvpidlab_04 +0.336`, `issue15742_bmi423 3,185 Hz +0.448`, `martian2_sd_gap +0.231`, `issue15816_fc_freeze_01 +0.114`, `issue10792_roll_sp_jump +0.454`, Leica `+0.113`). Blind Sealed 24-window e-values hit `E_vs_gen0 = 28,309.5` and `E_vs_Meta_v0 = 632.2`, with `HARNESS-SHIFT` preservation passing on both Blind Sealed (`retention = 1.334x >= 0.70`) and L5 OOD (`retention = 1.325x >= 0.65`).

### 3-Kernel Cross-Silicon Parity and Formal Verification

| Target Silicon | `Meta v1` Twin FNV-1a | `l4v6_001` FNV-1a | `lockstep-simd` 32D FNV-1a | Footprint / Checks |
| --- | --- | --- | --- | --- |
| Apple M5 Pro (`aarch64` native) | `0xb50c59797f9b4464` | `0x356b22ea45b7fda8` | `0x3ecb677e099ccfc1` | Reference native execution |
| STM32H747 Cortex-M7 (Unicorn ELF) | `0xb50c59797f9b4464` | `0x356b22ea45b7fda8` | `0x3ecb677e099ccfc1` | `32,880 / 49,152 B` Flash, `48 / 2,048 B` DTCM, `0` panics, `25.1 µs` `l4v6` WCET |
| Browser WASM32 (`lockstep_wasm.wasm`) | `0xb50c59797f9b4464` | `0x356b22ea45b7fda8` | `0x3ecb677e099ccfc1` | `29,780 B` binary, verified live in headless Chrome DOM |
| Jetson Orin NX (`aarch64-linux-gnu`) | compiles clean | compiles clean | compiles clean | `cargo check --target aarch64-unknown-linux-gnu` PASS |
| Z3 5.5.0 Formal SMT | 5/5 UNSAT | 5/5 UNSAT | 5/5 UNSAT | SHM 128 B disjointness, wire bounds, clamp bounds, SGM FWER, BIBO contraction |

![Dual-Axis NEON + Strict-Ville RSI and Cross-Silicon Gate](docs/media/bench_dual_rsi_silicon.png)

## 6. Local Verification and Observatory

Everything in this repository runs locally without external CDNs or cloud pushes:

```bash
# Run all 9 automated verification gates and regenerate evidence/RELEASE_MANIFEST.json
./scripts/reproduce_all.sh

# Launch the local 4-tab Rust-WASM instrumentation observatory
python3 -m http.server 8765 --directory observatory/dashboard
# Open http://127.0.0.1:8765 in a browser
```

For architectural rationale, threat model, and literature references, see [DESIGN.md](DESIGN.md). For the scoped upstream PR description targeting `elodin-sys/elodin:main`, see [PR_DESCRIPTION.md](PR_DESCRIPTION.md).
