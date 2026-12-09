# Aleph-Lockstep

Direct engineering follow-up to Daniel Driscoll's two technical prompts on `betaflight-sitl` (migrating the 8 kHz lockstep bridge from Python `post_step` to native `pre_commit` with before-and-after loaded timing, and measuring how real physical quadcopters diverge from simulation).

This repository holds the companion measurement suite, microarchitectural roofline, BLAKE3 determinism forensics, real-drone reality audit, HITL wire protocol verification, Ring-0 verified Dual-Axis RSI campaign, and local Rust-WASM instrumentation observatory. The standalone upstream PR (`feat/betaflight-sitl-pre-commit`, touching only `examples/betaflight-sitl/`) lives in a separate local git worktree off `elodin-sys/elodin` `HEAD 40be345` with its ready-to-paste PR writeup in [PR_DESCRIPTION.md](PR_DESCRIPTION.md).

## 1. Upstream `betaflight-sitl` `pre_commit` Migration Results

The upstream PR migrates `examples/betaflight-sitl` from single-threaded Python `post_step` (synchronous DB commit + `78,002` DB pulls per 10 s run) to Elodin's `pre_commit` pipeline with a zero-allocation Rust `NativeStepHook` (`examples/betaflight-sitl/hook/`), `write_behind` commits (`0` DB pulls), BLAKE3 determinism witnesses, and offline hook replay. All 549 pytest tests and the live Package E `RACE_GUIDANCE=truth RACE_COURSE=single` 360,000-tick race flight (`rms=0.070990 m < 0.300 m`) pass.

Every row below runs live Betaflight `2026.6.1` for 10.0 s (80,000 ticks at 8 kHz; 78,000 steady-state ticks after 2,000-tick warmup) on Apple M5 Pro (`128 B` cache lines, `125 µs` tick budget). Loaded runs execute under 4 concurrent `64 MiB` UMA memory-bandwidth aggressors.

| Mode | Commits | DB Pulls | Idle RT p50 / p95 (µs) | Loaded RT p50 / p95 (µs) | Loaded Resets | Unpaced Throughput |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `post-step` (Python) | `synchronous` | 78,002 | 54.4 / 158.1 | 99.8 / 163.5 (max 2,162) | 24 | 15.0 kHz (1.88x) |
| `pre-commit` (Python) | `write_behind` | 0 | 51.3 / 141.4 | 92.9 / 151.3 (max 854) | 0 | 8.2 kHz (1.02x) |
| `pre-commit` (Rust PR) | `write_behind` | 0 | 30.3 / 91.2 | 56.0 / 108.2 (max 1,041) | 2 | 19.3 kHz (2.41x) |

Moving out of the Python `post_step` path drops loaded p95 latency from `163.5 µs` (over the `125 µs` 8 kHz deadline) down to `108.2 µs` (`-33.8%` p95, `-51.8%` max tail) and increases unpaced CI throughput by `+28.4%`.

## 2. 4-Tier + Cranelift AOT 8 kHz Roofline and `CNTVCT_EL0` Attribution

To find where the remaining `56 µs` goes after leaving Python, I instrumented every hook phase with inline ARM64 `CNTVCT_EL0` timestamps (`crates/lockstep-hook`) and built two architectural ceilings on top of the PR:

1. Tier 3b (`aleph_udp_guard_step`): live Betaflight UDP plus inline `#![no_std]` `l4v6_001` MEKF + freshness guard inside the same `pre_commit` hook.
2. Tier 4a (`aleph_shm_lockstep_step`): `128 B` cache-line-aligned Wait-Free Shared Memory (`512 B` per drone, disjoint FDM+RC request lines and motor response line) eliminating kernel UDP syscalls inside a full Elodin DB world.
3. Tier 4b (`bench/aot-host`): standalone zero-Python Rust host directly linking Elodin's Cranelift-exported `step.o` (`_elodin_model_kernel_step`, 1,044 ARM64 instructions, zero external runtime calls, `400 B` physics state) against 128 B Wait-Free SHM and inline `l4v6_001`.

| Tier | Commits | Loaded 4x64 MiB RT p50 / p95 (µs) | Loaded Late Ticks | Unpaced Ceiling | `CNTVCT_EL0` IPC p50 | Inline `l4v6_001` p50 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| T1: `post-step` (Python UDP) | `synchronous` | 99.8 / 163.5 | 24 resets | 15.0 kHz (1.9x) | ~43 µs | n/a |
| T3a: `pre-commit` (Rust PR) | `write_behind` | 56.0 / 108.2 | 2 resets | 19.3 kHz (2.4x) | 42.5 µs | n/a |
| T3b: Rust UDP + inline `l4v6_001` | `write_behind` | 59.8 / 117.5 | 0 | 18.9 kHz (2.4x) | 42.5 µs | 125 ns |
| T4a: 128 B SHM + inline `l4v6_001` | `write_behind` | 1.17 / 6.50 | 0 | 256.1 kHz (32.0x) | 125 ns | 42 ns |
| T4b: Cranelift AOT `step.o` Zero-Py | `no-db-aot` | 0.292 / 0.541 (AFAP) | 0 | 2.44 MHz (304.5x) | 125 ns | 42 ns |

Key microarchitectural findings from `evidence/roofline_8khz.json`:

- Over `99%` of native UDP hook time (`42.5 µs` p50) is kernel loopback UDP IPC, while the inline `#![no_std]` `l4v6_001` safety guard takes `42 ns` to `226 ns`.
- Wait-Free 128 B SHM cuts IPC by `290x` (`42.5 µs` to `125 ns`), cutting loaded 8 kHz p95 tail by `25.2x` (`163.5 µs` to `6.50 µs`) and reaching `256.1 kHz` (`32.0x` real time) inside a full Elodin DB world.
- Scaling `N` concurrent drones inside a single Elodin world over 128 B SHM (full 10 s takeoff flights, all drones verified `max_alt=2.61 m`, `max_motor=1.0`) reaches `467.7 k` aggregate drone-Hz at `N=8` (`58.5x` aggregate 8 kHz real time, `p95=15.96 µs`).
- Linking Cranelift `step.o` directly without Python reaches `2.32 MHz` idle and `2.44 MHz` loaded (`304.5x` real time, `292 ns` total tick = `84 ns` Cranelift physics + `125 ns` SHM IPC + `42 ns` `l4v6_001`).

![8 kHz Microarchitectural Roofline](docs/media/bench_8khz_roofline.png)

## 3. BLAKE3 Determinism Forensics: Pinpointing Betaflight's Upstream UDP Race

Running Elodin's 256-bit BLAKE3 witness recorder across two live 64,000-tick Betaflight `2026.6.1` UDP flights pinpointed a real upstream concurrency race to the exact byte (`evidence/witness_race_vs_shm.json`):

- First divergence: tick `56,002` (`t = 7.00025 s`, immediately after the `t = 7.0 s` throttle step), stage `after_hook:0`, hook `aleph_udp_guard_step`, channel `betaflight.motors`, byte `3` (`0x40` vs `0xc0`).
- Upstream root cause: `betaflight/src/platform/SIMULATOR/sitl.c:104,516-562`. `udpThread` (port `9003`) unlocks `mainLoopLock` when an FDM datagram arrives, while `udpRCThread` (port `9004`) updates RC state asynchronously with no happens-before barrier between FDM and RC.
- Offline hook replay (`el.determinism.replay_hook`) verified all `64,000` ticks (`16,640,000` wire bytes) at `93.23x` real time with `0` mismatches.
- Wait-Free 128 B SHM packs FDM (`144 B`) and RC (`40 B`) under one atomic `Release` fence before incrementing the request sequence counter. Across `20` consecutive independent runs (`160,000` ticks total), all `20/20` runs produced the identical 256-bit BLAKE3 witness root `a36025bc490bf73e2b834cb5d9dbdc163c9e82d6a3e89e8667d4389fa7f022a0` with `0` mismatched bytes (`84.33x` offline replay).

## 4. Real-Drone vs. Simulation Audit, HITL Protocols, and Elodin Foundry

To answer Daniel's Discord prompt on comparing real quadcopters against simulation without fabricating hardware claims, I separated all 13 real physical quadcopter Betaflight blackbox logs (`.bbl`/`.bfl`) plus the Swiss UZH-FPV Leica laser-tracked real drone dataset into a strict Dev split (7 `.bbl` + 1 Dev UZH-FPV) and a single-shot Blind Sealed split (6 `.bbl`/`.bfl` + 1 Sealed UZH-FPV 45-degree flight `uzh_indoor_45_2`).

1. Live 8 kHz Betaflight SITL stick-replay (`evidence/reality_gap_baseline.json`): replaying exact pilot RC sticks from physical flight `bf_2026_fpvpidlab_01` into live Betaflight `2026.6.1` at 8,000 Hz (84,000 ticks at `16.2 kHz`) revealed a direct 3-axis gyro RMSE of `17.01 deg/s`, a hardware-to-SITL phase lag gap of `1.0 ms` real vs `4.0 ms` SITL, and a `13.03 dB` spectral PSD mismatch.
2. Betaflight MSP v1/v2 POSIX PTY HITL (`crates/msp-hitl`, `evidence/hitl_protocol_audit.json`): executed `1,000` 4-frame control cycles (`2,000` MSP v1 XOR frames + `2,001` MSP v2 CRC8-DVB-S2 `0xD5` frames) across raw `cfmakeraw` `openpty` serial descriptors with `0` CRC/framing errors, `p50=27.50 µs`, `p95=64.21 µs`.
3. Live stock `elodin-db v0.22.0` Impeller2 TCP stall audit (`evidence/hitl_protocol_audit.json`): explicitly evaluates Daniel Driscoll's Dec 8, 2026 upstream commit `8acd386` (`libs/db/src/vtable_stream.rs`, `RealTimeStage::next` -> `next_latest`). While `8acd386` eliminates server-side missed wakeups, a stalled TCP subscriber still accumulates stale Impeller2 packets in kernel `SO_RCVBUF`. Under a 500 ms subscriber stall, `stock_fifo` hit `503.953 ms` peak post-stall Age-of-Information (`1,151` stale frames over 10 ms), while `drain_latest` cut peak AoI to `1.048 ms` (`480.9x` reduction, `516` stale frames skipped, `0` stale frames processed).
4. Elodin Foundry verification (`evidence/foundry_precommit_audit.json`): ran Elodin Foundry's `compile_simulation_ontology` and `verify_run` against an 80,000-tick `pre_commit` DB, passing `5/5` invariants (`27` exported Parquet tables, `80,001` rows, quaternion unit norm error `3.33e-16`, altitude corridor `[0.0, 2.611 m]`, evidence SHA `3628e326b1410671...`).

![Witness Forensics, HITL Timing, and 14-Flight Reality Audit](docs/media/bench_witness_and_reality.png)

![Native Apple Metal Elodin 3D Overlay](docs/media/elodin_native_3d_overlay.png)

## 5. Immutable Ring-0 TCB and Witness-Grounded Dual-Axis RSI

All recursive self-improvement experiments ran under an immutable Ring-0 Trusted Computing Base (`tcb/`, SHA-256 `04031b4618aec621af0d09eaa39c377122098ef79db2282b9a17d30d2ccc64af`, tamper seal verified identical before and after the campaign) using live `gpt-6-luna` calls (`17` total calls, `$0.0399` total spend, `evidence/dual_axis_rsi_campaign.json`).

### Axis A: 0-Bit Witness-Grounded Systems RSI (`fast_marshal.rs`)

An Alive2-style BLAKE3 equivalence gate requires candidate wire marshalers to produce `0` bit differences across `2,080,000` wire bytes (`8,000` ticks) before timing is measured under 4x64 MiB UMA contention (`64x` batched `CNTVCT_EL0` brackets giving `0.65 ns` resolution):

- Adversarial negative control: perturbing barometric lapse rate by `1e-6` (`12.0 -> 12.000001` in `pack_fdm_fast`) was caught and rejected immediately at tick `0`, channel `betaflight.fdm`, byte `136` (`0x8e` vs `0xb6`).
- Champion (`sys_cand_1`): 0-bit BLAKE3 witness identical (`a36025bc490bf73e...`), reducing 4x64 MiB UMA latency from `p50=8.34 / p95=9.30 / p99=9.90 ns` down to `p50=7.16 (-14.1%) / p95=7.81 (-16.0%) / p99=8.26 ns (-16.6%)` (`t=3.948`, `5/5` paired trials faster).

### Axis B: Matched-Budget Metacognitive Reality-Gap RSI (`twin_evolved.rs` + `meta_improver/`)

All twin rollouts execute strictly free-running (zero teacher forcing: `prev_gyro_dps` is zeroed for every `tick > 0` inside Rust `aleph_twin_eval_batch`). Every arm starts cold from `gen_000` with matched inner budget `K=4` on Dev only:

| Arm / Candidate | Dev Mean (7 BBL) | Dev RMSE (deg/s) | Dev Lag Err (ms) | Blind Sealed 6 BBL | Blind Sealed Leica 45 deg | L5 OOD 2.5x Jitter |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `gen_000` (Stock SITL) | 0.5110 | 14.87 | 7.43 | 0.4016 | 0.4832 | 0.4773 |
| Fixed `Meta v0` (`K=4` cold) | 0.5298 | 13.70 | 7.55 | 0.4158 | 0.4609 | 0.4994 |
| Self-Mod `Meta v1` (`K=4` cold) | 0.4894 (rejected) | n/a | n/a | n/a | n/a | n/a |
| Self-Mod `Meta v2` (`K=4` cold) | 0.6600 | 11.85 | 2.30 | 0.4796 | 0.5773 | 0.7072 |

Statistical certification and honest Blind Sealed diagnosis:

- Dual SGM CTHS Certification (`alpha_global=0.05`, `alpha_spent=0.0375 <= 0.05`): Hypothesis 1 (`Champion > gen_000`, `14/14` Dev half-flight segments improved, `delta=+0.1568`, `p=6.10e-5`, `E=13.85`, `t=6.38`) PASS; Hypothesis 2 (`Self-Mod Meta v2 > Fixed Meta v0`, `delta=+0.1309`, `p=8.54e-4`, `E=8.36`, `t=4.66`) PASS.
- What Loop-2 discovered: rewriting `meta_improver/diagnose.py` and `propose_patch.py` moved the agent from 1st-order time-constant tuning to a `56 B` `#![no_std]` per-axis 2nd-order underdamped closed-loop rate model (`omega_n=180` roll/pitch, `105` yaw, `zeta=0.82`, 1-tick transport delay + feedforward derivative).
- Honest Blind Sealed transfer (`evidence/sealed_reality_eval.json`): on 4 of 6 unseen physical quadcopters (`fpvpidlab_03` RMSE `26.5 -> 15.6 deg/s` `-41.1%`; `fpvpidlab_04` 1,831 deg/s RMSE `19.7 -> 10.5 deg/s` `-46.7%`, lag `8.95 -> 1.48 ms`; `martian2_sd_gap` `+0.155`; `issue15816_fc_freeze_01` `+0.101`) and on the unseen Swiss UZH-FPV Leica 45-degree flight (`0.4832 -> 0.5773`, lag `4.55 -> 0.70 ms`), Meta v2 delivered large gains. On 2 lower-rate / step-fault Sealed logs (`issue15742_bmi423` `-0.091`, `issue10792_roll_sp_jump` `-0.120`), explicit-Euler `omega_n * dt` overshot coarse logging intervals (`dt > 2.5 ms`), honestly yielding a `HARNESS-SHIFT` sealed retention ratio of `0.523x` (`preservation_ok=false`) while passing L5 OOD (`retention=1.543x`, `preservation_ok=true`). Replacing explicit Euler with Tustin bilinear discretization is the direct next step.

### Cross-Silicon Verification and Formal Proofs

| Target Silicon | `Meta v2` Twin FNV-1a | `l4v6_001` FNV-1a | Footprint / Checks |
| --- | --- | --- | --- |
| Apple M5 Pro (`aarch64` native) | `0x1d04fb8c2c1ea9f2` | `0x356b22ea45b7fda8` | Reference native execution |
| STM32H747 Cortex-M7 (Unicorn ELF) | `0x1d04fb8c2c1ea9f2` | `0x356b22ea45b7fda8` | `22,602 / 32,768 B` Flash, `56 / 2,048 B` DTCM, `0` panics, `23.6 µs` WCET @ 480 MHz |
| Browser WASM32 (`lockstep_wasm.wasm`) | `0x1d04fb8c2c1ea9f2` | `0x356b22ea45b7fda8` | `21,336 B` binary, verified live in headless Chrome DOM |
| Jetson Orin NX (`aarch64-linux-gnu`) | compiles clean | compiles clean | `cargo check --target aarch64-unknown-linux-gnu` PASS |
| Z3 5.5.0 Formal SMT | 4/4 UNSAT | 4/4 UNSAT | SHM disjoint lines, wire bounds, twin clamp bounds, SGM CTHS FWER |

![Dual-Axis RSI, Blind Sealed Transfer, and Cross-Silicon Gate](docs/media/bench_dual_rsi_silicon.png)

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
