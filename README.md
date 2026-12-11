# Aleph-Lockstep

[Live 3-Kernel WASM Observatory](https://raaaaaif.github.io/aleph-lockstep/) | [Upstream `pre_commit` PR Branch](https://github.com/raaaaaif/elodin/tree/feat/betaflight-sitl-pre-commit) | [Design Notes](DESIGN.md) | [PR Summary](PR_DESCRIPTION.md)

Closing an 8,000 Hz software-in-the-loop (SITL) drone loop leaves `125 µs` per tick for rigid-body physics, sensor modeling, real flight-controller firmware, and telemetry persistence. Standard Python callbacks and loopback UDP sockets break that deadline under memory contention, introduce thread-scheduling nondeterminism into flight firmware, and leave a large gap between simulated dynamics and physical quadcopters.

Aleph-Lockstep solves all three problems end to end in one verified stack. It migrates Elodin's `examples/betaflight-sitl` 8 kHz lockstep bridge from Python `post_step` to native `pre_commit`, replaces kernel loopback UDP with a wait-free 128 B shared-memory patch in real Betaflight `2026.6.1` C firmware, closes the live 8 kHz gap against real quadcopter blackbox flights, and pushes the systems architecture, microarchitectural verification, and recursive self-improvement (RSI) built across my earlier repositories (`Elodin Foundry`, `MARGIN`, `Aleph Margin`, and `Aleph Gödel`) to hardware and statistical limits.

The scoped upstream PR (`feat/betaflight-sitl-pre-commit`, modifying only `examples/betaflight-sitl/` off `elodin-sys/elodin` `40be345`) lives in a separate local git worktree with its ready-to-paste summary in [PR_DESCRIPTION.md](PR_DESCRIPTION.md). This repository contains the companion microarchitectural roofline, real Betaflight `2026.6.1` shared-memory C patch, BLAKE3 determinism forensics, live 8 kHz real-drone reality closure, HITL protocol checks, Ring-0 verified Dual-Axis RSI suite, and local 3-kernel Rust-WASM instrumentation observatory.

## Results at a Glance

| Engineering Axis | Headline Result | Verification Artifact |
| --- | --- | --- |
| Upstream `betaflight-sitl` `pre_commit` PR | Loaded 8 kHz p95 drops `163.5 -> 108.2 µs` (`-33.8%`, inside `125 µs` budget); DB pulls `78,002 -> 0`; CI throughput `+28.4%`; `549/549` pytest + Package E race (`0.071 m`) PASS | [PR_DESCRIPTION.md](PR_DESCRIPTION.md), `evidence/pr_betaflight_8khz_matrix.json` |
| Real Betaflight `2026.6.1` 128 B SHM & Cranelift AOT | Loaded 8 kHz p95 drops to `6.25 µs` (`26.2x` tail cut, `0` resets); zero-Python Cranelift `step.o` + real Betaflight C hits `1.19 MHz` (`149.1x` RT, `834 ns` p50); Apple M5 Pro `128 B` vs `64 B` L2/fabric coherency `1.98x` | `patches/betaflight-shm-128b-lockstep.patch`, `evidence/real_bf_shm_roofline.json` |
| BLAKE3 Forensics & Live 32-Drone ARM64 NEON SIMD | Pinpointed upstream Betaflight `sitl.c` UDP race at tick `56,002` byte `3` (`0x40` vs `0xc0`) and proved `20/20` bit-identical real-BF SHM runs (`1.28M` ticks); `otool -tV` NEON RSI cuts scalar FP `79 -> 0`, runs live in 32-drone Elodin at `1.326x` (`12/12`, `p = 0.000244`, `0-bit` BLAKE3, `6.31M` drone-Hz replay) | `evidence/witness_race_vs_shm.json`, `evidence/axis_a_neon_simd_rsi.json`, `evidence/live_32drone_neon_elodin.json` |
| Live 8 kHz Real-Betaflight SITL Reality Closure & HITL | Calibrating 3 physical `DroneConfig` parameters strictly on Dev cuts Blind Sealed live 8 kHz RMSE by `-65.1%` pure plant (`39.95 -> 13.93 deg/s`, yaw `-68.9%`, `r = 0.996 / 0.998`, `0.0 deg/s` repeat drift); live `elodin-db v0.22.0` Impeller2 AoI cut `480.9x`; MSP v1/v2 PTY HITL `0` CRC errors | `evidence/live_sitl_reality_closure.json`, `evidence/hitl_protocol_audit.json`, `evidence/foundry_precommit_audit.json` |
| Zero-Spoiler Pure-Waveform RSI & 3-Kernel Silicon Gate | `0` physics hints in Loop 2, `100%` pure waveform scorer (`0%` self-report, `0%` passthrough); peek-free `3/3` strict Ville CTHS (`alpha = 0.04375 <= 0.05`); `13/13` independent real quadcopter wins over Fixed `Meta v0` (`p = 0.000122`, `$0.0254`); `32 B` DTCM bit-exact across ARM64, Cortex-M7 Unicorn, and live browser WASM32 + Z3 `5/5 UNSAT` | `evidence/dual_axis_rsi_campaign.json`, `evidence/sealed_reality_eval.json`, `evidence/l5_ood_eval.json` |

## 1. Upstream `betaflight-sitl` `pre_commit` Migration

In Elodin's original `examples/betaflight-sitl`, the lockstep bridge ran inside Python `post_step`. That forced a synchronous database commit and a table pull back into Python on every 8 kHz tick (`78,002` pulls per 10 s flight). Under memory contention, those synchronous round-trips pushed p95 tick latency past the `125 µs` real-time budget.

The upstream PR migrates `examples/betaflight-sitl` to Elodin's `pre_commit` hook interface with a zero-allocation Rust `NativeStepHook` (`examples/betaflight-sitl/hook/`), `write_behind` commits (`0` DB pulls), 256-bit BLAKE3 witness channel recording, and offline hook replay. All 549 pytest tests and the live Package E `RACE_GUIDANCE=truth RACE_COURSE=single` 360,000-tick race flight (`rms = 0.070990 m < 0.300 m`) pass.

Every row below runs live Betaflight `2026.6.1` for 10.0 s (`80,000` ticks at 8 kHz; `78,000` steady-state ticks after 2,000-tick warmup) on Apple M5 Pro (`125 µs` tick budget). Loaded runs execute under 4 concurrent `64 MiB` UMA memory-bandwidth aggressors.

| Mode | Commits | DB Pulls | Idle RT p50 / p95 (µs) | Loaded RT p50 / p95 (µs) | Loaded Resets | Unpaced Throughput |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `post-step` (Python) | `synchronous` | 78,002 | 54.4 / 158.1 | 99.8 / 163.5 (max 2,162) | 24 | 15.0 kHz (1.88x) |
| `pre-commit` (Python) | `write_behind` | 0 | 51.3 / 141.4 | 92.9 / 151.3 (max 854) | 0 | 8.2 kHz (1.02x) |
| `pre-commit` (Rust PR) | `write_behind` | 0 | 30.3 / 91.2 | 56.0 / 108.2 (max 1,041) | 2 | 19.3 kHz (2.41x) |

Leaving Python `post_step` brings loaded p95 latency from `163.5 µs` down to `108.2 µs` (`-33.8%` p95, `-51.8%` max tail, inside the `125 µs` budget) and raises unpaced CI throughput by `+28.4%`.

## 2. Real Betaflight `2026.6.1` 128 B Wait-Free SHM Roofline and Apple M5 Pro Cache Hierarchy

Even after leaving Python, the native UDP hook still spent `56.0 µs` median per tick. To locate that remaining cost, I added zero-syscall ARM64 `CNTVCT_EL0` phase instrumentation (`crates/lockstep-hook`), patched real Betaflight `2026.6.1` C firmware (`patches/betaflight-shm-128b-lockstep.patch`) for single-threaded wait-free 128 B shared-memory lockstep with a deterministic virtual clock (`5,000,000 µs + llround(ts * 1e6)`), and linked Elodin's Cranelift-exported `step.o` (`_elodin_model_kernel_step`, 1,044 ARM64 instructions, `400 B` state, zero runtime calls) directly against the real firmware binary (`bench/aot-host`).

| Tier (Real Betaflight `2026.6.1` C Firmware) | Commits | Loaded 4x64 MiB RT p50 / p95 (µs) | Loaded Resets | Unpaced Ceiling | Firmware `max_z` |
| --- | --- | ---: | ---: | ---: | ---: |
| T1: `post-step` (Python UDP) | `synchronous` | 99.8 / 163.5 | 24 | 15.0 kHz (1.9x) | verified |
| T3a: `pre-commit` (Rust UDP PR) | `write_behind` | 56.0 / 108.2 | 2 | 19.3 kHz (2.4x) | verified |
| T3b: Rust UDP + inline `l4v6_001` | `write_behind` | 59.8 / 117.5 | 0 | 18.9 kHz (2.4x) | verified |
| T4a: Real BF C 128 B SHM + inline `l4v6_001` | `write_behind` | 1.63 / 6.25 | 0 | 156.9 kHz (19.6x) | 20.106 m |
| T4a-4D: 4x Real BF C Processes (1 World) | `write_behind` | n/a (AFAP) | 0 | 291.5 k drone-Hz (36.4x) | 20.106 m x4 |
| T4b: Cranelift AOT `step.o` + Real BF C (Loaded) | `no-db-aot` | 0.834 / 1.000 (AFAP) | 0 | 1.19 MHz (149.1x) | 20.1062 m |

Key microarchitectural findings from `evidence/real_bf_shm_roofline.json` and `evidence/roofline_8khz.json`:

- Over `99%` of native UDP hook time (`42.5 µs` p50) is kernel loopback UDP IPC. Real Betaflight `2026.6.1` 8 kHz gyro filtering, PID, and motor mixing take `292 ns` p50, and the inline `#![no_std]` `l4v6_001` safety guard from Aleph Gödel takes `83 ns` p50.
- Replacing loopback UDP with 128 B wait-free SHM in real Betaflight C cuts loaded 8 kHz p95 tail by `26.2x` vs Python `post-step` (`163.5 -> 6.25 µs`) and `17.3x` vs the Rust UDP PR (`108.2 -> 6.25 µs`) with `0` resets and `0` DB pulls.
- Linking Cranelift AOT `step.o` directly to real Betaflight `2026.6.1` C firmware reaches `1.07 MHz` (`134.1x` RT) idle and `1.19 MHz` (`149.1x` RT) under `4x64 MiB` UMA contention (`total p50 = 834 ns`: `125 ns` Cranelift physics, `292 ns` real Betaflight PID, `83 ns` inline `l4v6_001`).
- Apple M5 Pro hardware cache-coherency probe (`aleph_bench_cacheline_coherency`, `500,000` atomic RMW ops/core): `N=2` cores measure `15.81 ns` (`8 B`) vs `2.72 ns` (`64 B`) vs `2.73 ns` (`128 B`) (`1.00x`, isolating the `64 B` L1D line); `N=4` cores measure `39.50 / 3.90 / 2.70 ns` (`1.44x`); `N=8` cores measure `59.10 / 4.81 / 2.43 ns` (`1.98x` faster than x86 `align(64)` and `24.3x` faster than `8 B`, isolating Apple M5 Pro's `128 B` cross-cluster L2/fabric coherency granule). In half-duplex single-slot lockstep (`packed64` vs `disjoint128`), throughput ties (~`1.15-1.22 MHz`) because only one core writes the slot per half-cycle; `align(128)` pays off specifically under concurrent multi-core writers.

![Real Betaflight 8 kHz Roofline and M5 Pro Cache Hierarchy](docs/media/bench_8khz_roofline.png)

## 3. BLAKE3 Determinism Forensics: Pinpointing and Fixing Betaflight's Upstream Race

Bit-exact reproducibility is essential for regression testing flight software: if two runs with identical inputs diverge, diffing a controller patch against a baseline is unreliable. Running Elodin's 256-bit BLAKE3 witness recorder across two live 64,000-tick stock Betaflight `2026.6.1` UDP runs isolated an upstream concurrency bug to the exact byte (`evidence/witness_race_vs_shm.json`):

- First divergence: tick `56,002` (`t = 7.00025 s`, immediately after the `t = 7.0 s` throttle step), stage `after_hook:0`, hook `aleph_udp_guard_step`, channel `betaflight.motors`, byte `3` (`0x40` vs `0xc0`).
- Upstream root cause: `betaflight/src/platform/SIMULATOR/sitl.c:104,516-562` plus `micros64()` host wall-clock drift (`sitl.c:694-716`). `udpThread` (port `9003`) unlocks `mainLoopLock` on FDM arrival while `udpRCThread` (port `9004`) mutates RC state asynchronously with no happens-before barrier.
- Real Betaflight `2026.6.1` 128 B SHM fix (`patches/betaflight-shm-128b-lockstep.patch`): unifying FDM (`144 B`) and RC (`40 B`) on the main scheduler thread under a single `Acquire`/`Release` fence with deterministic virtual time removes both sources of nondeterminism. Across `20` independent `64,000`-tick live runs (`1,280,000` real Betaflight ticks total), all `20/20` runs produced the identical 256-bit BLAKE3 witness root `29e0a64edb09b8a74286296ce9797c28ab8ca2d34be915b2a8f64fef754f7b78` with `0` mismatched bytes (`90.96x` offline raw hook replay across `4,160,000` wire bytes).

## 4. Live 8 kHz Real-Betaflight SITL Reality Closure, HITL Protocols, and Elodin Foundry

To measure and close how real quadcopters diverge from Betaflight SITL without overfitting, I partitioned 13 real physical quadcopter Betaflight blackbox logs (`.bbl`/`.bfl`) plus the Swiss UZH-FPV Leica laser-tracked drone dataset once up front into a Dev split (7 `.bbl` + 1 Dev UZH-FPV) and a single-shot Blind Sealed split (6 `.bbl`/`.bfl` + 1 unseen 45-degree Leica flight `uzh_indoor_45_2`).

1. Live 8,000 Hz Real-Betaflight SITL closed-loop reality closure (`reality/close_live_sitl_reality_gap.py`, `evidence/live_sitl_reality_closure.json`): replayed unstrided 1,000 Hz airborne windows from 4 real 5-inch Betaflight 4.5.2 freestyle flights directly through live 8 kHz Elodin 6-DoF physics plus real Betaflight `2026.6.1` over 128 B SHM (`~179 kHz = 22x` real time). Calibrating 3 physical `DroneConfig` parameters strictly on Dev (`fpvpidlab_01`, `02`: `motor_time_constant: 0.020 -> 0.014 s`, `motor_torque_coeff: 0.012 -> 0.035`, `inertia_diagonal: [0.0025, 0.0025, 0.0040] -> [0.0022, 0.0022, 0.0030]`) plus the closed-form inverse of Betaflight `ACTUAL` rates `u = sign(sp) * (-70 + sqrt(4900 + 2400*|sp|)) / 1200` and evaluating single-shot blind on unseen `fpvpidlab_03` and `fpvpidlab_04`:

| Live 8 kHz Split (Unstrided 1 kHz Real Quads) | Stock Raw RC RMSE | Stock Rate-Matched RMSE | Calib 5-in Live SITL RMSE | Pure Plant Cut | Pure Yaw Cut | Spectral PSD Gap |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev (`fpvpidlab_01`, `02`) | 17.77 deg/s | 10.10 deg/s | 8.28 deg/s | -18.1% | -38.0% | 10.12 -> 9.57 dB |
| Blind Sealed (`fpvpidlab_03`, `04`) | 34.38 deg/s | 39.95 deg/s | 13.93 deg/s | -65.1% | -68.9% | 10.38 -> 8.73 dB |
| Blind Sealed `fpvpidlab_04` Detail | 23.15 deg/s | 23.17 deg/s | 10.56 deg/s | -54.4% | -63.1% | r = [0.996, 0.966, 0.998] |

Repeating Blind Sealed `bf_2026_fpvpidlab_04` twice across `84,795` live 8 kHz ticks produced `0.0 deg/s` max sample difference. On Blind Sealed `bf_2026_fpvpidlab_03`, normalized slice Pearson lag drops `28.0 -> 18.5 ms` against `5.0 ms` real lag; `.bbl` header inspection attributes the remaining `13.5 ms` cyber-layer roll lag during its `573 deg/s` reversal (`-228 -> +345 deg/s`) to the pilot's tuned freestyle feedforward (`ff_weight=120/125/120`, `1,080 deg/s` rates) versus stock un-tuned SITL `betaflight_eeprom.bin`.

2. Betaflight MSP v1/v2 POSIX PTY HITL (`crates/msp-hitl`, `evidence/hitl_protocol_audit.json`): executed `1,000` 4-frame control cycles (`2,000` MSP v1 XOR frames + `2,001` MSP v2 CRC8-DVB-S2 `0xD5` frames) across raw `cfmakeraw` `openpty` serial descriptors with `0` CRC/framing errors, `p50 = 27.50 µs`, `p95 = 64.21 µs`.
3. Live stock `elodin-db v0.22.0` Impeller2 TCP stall audit (`evidence/hitl_protocol_audit.json`): evaluates upstream `elodin-db` commit `8acd386` (`libs/db/src/vtable_stream.rs`, `RealTimeStage::next` -> `next_latest`). Server-side coalescing fixes wakeups while a client is awake, but a stalled TCP subscriber still buffers stale Impeller2 frames inside kernel `SO_RCVBUF`. Under a 500 ms stall, `stock_fifo` hit `503.953 ms` peak post-stall AoI (`1,151` stale frames over 10 ms), while `drain_latest` cut peak AoI to `1.048 ms` (`480.9x` reduction, `516` stale frames skipped, `0` stale processed).
4. Elodin Foundry verification (`evidence/foundry_precommit_audit.json`): ran Elodin Foundry's `compile_simulation_ontology` and `verify_run` against an 80,000-tick `pre_commit` DB, passing `5/5` invariants (`27` exported Parquet tables, `80,001` rows, quaternion unit norm error `3.33e-16`, altitude corridor `[0.0, 2.611 m]`, evidence SHA `3628e326b1410671...`).

![Live 8 kHz Reality Closure, Witness Forensics, and 14-Flight Audit](docs/media/bench_witness_and_reality.png)

![Native Apple Metal Elodin 3D Overlay](docs/media/elodin_native_3d_overlay.png)

## 5. Immutable Ring-0 TCB and Zero-Spoiler Dual-Axis Strict-Ville RSI

Most agentic self-improvement demos leak domain recipes into meta-prompts, reward hackable scalar outputs, or overfit a single benchmark without family-wise error control. Here, every RSI run executes under an immutable Ring-0 Trusted Computing Base (`tcb/`, SHA-256 `6227fd7dec8669c2fb6f686ff9b455515af093a8b6d792a25446ee0d1090153e`, tamper seal verified identical start == end) using `19` live `gpt-6-luna` calls (`$0.0480` total spend across both axes: `6` calls / `$0.0226` on Axis A, `13` calls / `$0.0254` on Axis B). All 3 hypotheses live inside one peek-free unified SGM Confirm-Then-Halve Spending (CTHS) ledger (`alpha_global = 0.05`, `alpha_spent = 0.04375 <= 0.05`) enforcing pure anytime-valid Ville's inequality (`E >= 1/alpha_j`, zero permutation fallback).

### Axis A: 32-Drone ARM64 NEON SIMD Assembly-Forensic RSI in Live Elodin (`crates/lockstep-simd` + `lockstep-hook`)

A 32-drone 6-DoF batch sensor/physics/marshal kernel (`7,936 B/tick`, `15,872,000` bytes verified `0-bit` IEEE-754 exact across `2,000` ticks) is evolved with live `otool -tV` ARM64 disassembly forensics fed back on every candidate (`scripts/run_axis_a_simd_rsi.py`, `evidence/axis_a_neon_simd_rsi.json`), then wired directly into a live 32-drone Elodin `pre_commit` simulation (`aleph_batch32_ref_step` vs `aleph_batch32_neon_step`, `bench/bench_live_32drone_neon.py`, `evidence/live_32drone_neon_elodin.json`):

- Adversarial negative control 1 (ISA baro lapse `12.0 -> 12.000001`): rejected at tick `0`, drone `0`, byte `136` (`0x48` vs `0xba`).
- Adversarial negative control 2 (ARM64 fused FMA 1-ULP drift on `GRAVITY_MPS2`): rejected at tick `0`, drone `3`, byte `32` (`0x7c` vs `0x7d`, 1 LSB).
- Champion (`simd_gen1_neon_pair_exact`): paired 2-wide ARM64 NEON (`vsqrtq_f64`, `vdivq_f64`, `vmulq_f64`, `vaddq_f64`, `vsubq_f64`, `vcvt_f64_f32`, 128-bit `str q5` RC tail, `#![no_std]` portable fallback for Cortex-M7 and WASM32). Real `otool -tV` disassembly shows Scalar FP instructions drop `79 -> 0` (`100%` eliminated), 128-bit NEON SIMD instructions rise `22 (12.9%) -> 156 (67.5%)`, NEON ALU rises `12 -> 119` (`9.9x`), `0 B` stack frame, and standalone 4x64 MiB UMA batch latency drops `267.56 -> 187.33 ns` (`1.428x`, `-30.0%`).
- Live 32-drone Elodin `pre_commit` execution (`evidence/live_32drone_neon_elodin.json`): across `4,000 x 32 = 128,000` live Elodin drone-ticks (`33,280,000` raw witness bytes, `max_alt = 3.9720 m`), `aleph_batch32_ref_step` and `aleph_batch32_neon_step` produce the identical 256-bit BLAKE3 witness root `e539392dc15812e18ddbd8cab30aa902295a7ffeb4a45057a58c07e9b73d9537` (`0` mismatches; offline NEON replay `6.31M` drone-Hz). Across `12` isolated paired interleaved trials under `4x64 MiB` UMA contention (`8,000` ticks = `256,000` drone-ticks/trial), live Elodin kernel latency drops `337.9 -> 254.8 ns` (`1.326x`, `-24.6%`, `12/12` wins, exact sign-flip `p = 0.000244`), total hook time drops `2,309.9 -> 2,187.1 ns` (`1.056x`, `10/12` wins, `p = 0.000977`), reaching `291,315` aggregate drone-Hz (`36.4x` RT).
- Unified CTHS Hypothesis 1 (`alpha_1 = 0.025`, threshold `40.0`, `N=24` paired UMA trials): `E_1 = 23,315.32 >= 40.0`, `p = 0.0001`, `t = 11.505`, `strict_ville_pass = True`.

### Axis B: Zero-Spoiler Pure-Waveform Metacognitive RSI (`twin_evolved.rs` + `meta_improver/`)

The Ring-0 scorer (`reality/twin_eval_lib.py`) evaluates strictly free-running `pred_gyro_dps[t]` only (`reality_score = 0.55*s_phys + 0.25*s_spec + 0.20*s_cyber`, with `0%` weight on self-reported lag scalars and `0%` weight on jitter passthrough; `jitter_us` is strictly causal previous-tick lag). Loop 2 (`meta_sys` in `scripts/run_dual_axis_rsi.py`) receives zero physics recipes, zero motor equations, and zero lag hints, seeing only the Ring-0 objective, `TwinStepInput`/`TwinStepOutput` schema (identical to `Meta v0`), and raw signed Dev receipts. Both arms start cold from `gen_000` with matched budget `K=6` under the synthetic Multi-Rate BIBO gate (`dt = 0.5..8.0 ms`):

| Arm / Candidate (Pure-Waveform Score) | Dev Mean (7 BBL) | Dev RMSE / PSD / Lag | Blind Sealed 6 BBL | Sealed RMSE / PSD / Lag | Blind Sealed Leica | L5 OOD 2.5x Jitter |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `gen_000` (Stock SITL) | 0.4363 | 14.87 / 33.5 dB / 10.63 ms | 0.3212 | 43.39 / 31.1 dB / 11.46 ms | 0.3999 | 0.4110 |
| Fixed `Meta v0` (`K=6` cold, 6/6 accepts) | 0.6127 | 11.06 / 19.8 dB / 3.24 ms | 0.5396 | 30.40 / 18.8 dB / 2.26 ms | 0.5420 | 0.6585 |
| Self-Mod `Meta v1` (`K=6` cold, zero-spoiler) | 0.6721 | 10.82 / 16.3 dB / 0.89 ms | 0.5897 | 29.79 / 16.0 dB / 0.84 ms | 0.4665 | 0.7036 |

Certification, independent flight-cluster tests, and single-shot Blind Sealed generalization (`evidence/dual_axis_rsi_campaign.json`, `evidence/sealed_reality_eval.json`, `evidence/l5_ood_eval.json`):

- Unified Peek-Free CTHS Hypothesis 2 (`Meta v1 > gen_000`, `alpha_2 = 0.0125`, threshold `80.0`, `N=28` Dev windows): `E_2 = 33,753.92 >= 80.0`, `delta = +0.2224`, `p = 0.0001`, `strict_ville_pass = True`.
- Unified Peek-Free CTHS Hypothesis 3 (`Self-Mod Meta v1 > Fixed Meta v0`, `alpha_3 = 0.00625`, threshold `160.0`, `N=28` Dev windows): `E_3 = 409.40 >= 160.0`, `delta = +0.0539`, `p = 0.0001`, `strict_ville_pass = True`.
- Independent physical flight-level cluster statistics (eliminating within-flight window autocorrelation): `Meta v1` beats `Meta v0` on `7/7` Dev flights (`exact sign-flip p = 0.007812`), `6/6` Blind Sealed flights (`exact sign-flip p = 0.015625`), and `13/13` combined independent real quadcopters (`exact sign-flip p = 0.000122`, exact binomial `p = 2^-13 = 0.000122`), improving all 3 waveform layers (`s_phys`, `s_spec`, `s_cyber`) simultaneously on both Dev and Blind Sealed.
- Autonomous zero-spoiler discovery: with zero physics hints in `meta_sys`, Loop 2 rewrote `diagnose.py` (`5.6 KB`) to compute weighted-loss attribution plus signed PSD/lag bias, identified motor-differential torque excitation as an unexploited schema cue, and evolved `twin_m1_g6_fast_rate_bandwidth` (`32 B` DTCM, unconditionally stable implicit `alpha = dt / (dt + tau)` with `dt`-adaptive bandwidth, per-axis inertia scaling `[0.96, 0.95, 1.04]`, and throttle/voltage-modulated quad-X motor-differential torque).
- Single-shot Blind Sealed transfer and honest boundary finding: all `6/6` unseen real quadcopters beat both `gen_000` and `Meta v0` (`E_vs_gen0 = 36,713.9`, `E_vs_Meta_v0 = 96.02`), passing `HARNESS-SHIFT` on both Blind Sealed (`retention = 1.139x >= 0.70`) and L5 OOD (`0.7036` vs `Meta v0 0.6585`, `retention = 1.241x >= 0.65`). On unseen Swiss UZH-FPV Leica (`uzh_indoor_45_2`, which carries no real motor channels and `>500 deg/s` yaw spins), `Meta v1` still beats `gen_000` (`0.3999 -> 0.4665`) while trailing `Meta v0` (`0.5420`) because `Meta v1` clamped setpoint at `500 deg/s` and relies on motor differential telemetry absent from optical-flow Leica logs.

### 3-Kernel Cross-Silicon Parity and Formal Verification

| Target Silicon | `Meta v1` Twin FNV-1a | `l4v6_001` FNV-1a | `lockstep-simd` 32D FNV-1a | Footprint / Checks |
| --- | --- | --- | --- | --- |
| Apple M5 Pro (`aarch64` native) | `0x468205b364337b72` | `0x356b22ea45b7fda8` | `0x3ecb677e099ccfc1` | Reference native execution |
| STM32H747 Cortex-M7 (Unicorn ELF) | `0x468205b364337b72` | `0x356b22ea45b7fda8` | `0x3ecb677e099ccfc1` | `33,256 / 49,152 B` Flash, `32 / 2,048 B` DTCM, `0` panics, `25.0 µs` `l4v6` WCET |
| Browser WASM32 (`lockstep_wasm.wasm`) | `0x468205b364337b72` | `0x356b22ea45b7fda8` | `0x3ecb677e099ccfc1` | `29,638 B` binary, verified live in headless Chrome DOM |
| Jetson Orin NX (`aarch64-linux-gnu`) | compiles clean | compiles clean | compiles clean | `cargo check --target aarch64-unknown-linux-gnu` PASS |
| Z3 5.5.0 Formal SMT | 5/5 UNSAT | 5/5 UNSAT | 5/5 UNSAT | SHM 128 B disjointness, wire bounds, clamp bounds, SGM FWER, BIBO contraction |

![Dual-Axis NEON + Strict-Ville RSI and Cross-Silicon Gate](docs/media/bench_dual_rsi_silicon.png)

## 6. Repository Layout and Local Verification

```text
patches/          Real Betaflight 2026.6.1 128 B wait-free SHM + virtual clock C patch
crates/           lockstep-core (#![no_std]), lockstep-simd (NEON), lockstep-hook (ABI v1),
                  lockstep-m7-elf (STM32H747), lockstep-wasm (wasm32), msp-hitl, lockstep-bbl
bench/            8 kHz real-BF SHM roofline, Cranelift AOT host, live 32-drone Elodin NEON bench
reality/          Live 8 kHz real-drone closure, unhackable pure-waveform scorer, HITL & Foundry audits
tcb/              Immutable Ring-0 TCB (SHA-256 sealed): Silicon/Unicorn/Z3 gate, SGM CTHS, asm forensics
meta_improver/    Self-modified Loop-2 Python diagnoser and patch proposer
evidence/         Machine-verified JSON receipts + SHA-256 RELEASE_MANIFEST.json
observatory/      Local 4-tab Rust-WASM32 instrumentation dashboard + native Metal Elodin KDL overlay
```

Everything in this repository runs locally without external CDNs or cloud pushes:

```bash
# Run all 9 automated verification gates and regenerate evidence/RELEASE_MANIFEST.json
./scripts/reproduce_all.sh

# Launch the local 4-tab Rust-WASM instrumentation observatory
python3 -m http.server 8765 --directory observatory/dashboard
# Open http://127.0.0.1:8765 in a browser
```

For architectural rationale, threat model, and literature references, see [DESIGN.md](DESIGN.md). For the scoped upstream PR description targeting `elodin-sys/elodin:main`, see [PR_DESCRIPTION.md](PR_DESCRIPTION.md).
