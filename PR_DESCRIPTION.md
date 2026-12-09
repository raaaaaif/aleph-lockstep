# feat(betaflight-sitl): migrate 8 kHz lockstep bridge to `pre_commit` and `NativeStepHook`

## Summary

Migrates `examples/betaflight-sitl` from single-threaded Python `post_step` (synchronous DB commit + per-tick DB pull) to Elodin's `pre_commit` lockstep architecture with a standalone zero-allocation Rust `NativeStepHook` (`examples/betaflight-sitl/hook/`), `write_behind` commits, BLAKE3 determinism witness support, and an idle/loaded/unpaced 8 kHz benchmark harness.

Only files inside `examples/betaflight-sitl/` are modified (`9` files changed, `+2,325 / -112` lines on branch `feat/betaflight-sitl-pre-commit` off `40be345`). Legacy `post_step` remains selectable via `ELODIN_BF_BRIDGE=post-step` for direct A/B reproduction.

## What Changed

- `examples/betaflight-sitl/hook/` (`Cargo.toml`, `src/lib.rs`, `build.py`): standalone Rust `cdylib` implementing `NativeStepHook` ABI v1 (`betaflight_step_init`, `betaflight_step`, `betaflight_step_destroy`), zero-allocation UDP FDM/RC/motor exchange with Betaflight SITL, optional 256-bit BLAKE3 witness channel recording (`betaflight.fdm`, `betaflight.rc`, `betaflight.motors`, and external `betaflight.servo_reply`), and offline replay verification.
- `examples/betaflight-sitl/main.py`: migrates the default execution path to `pre_commit` with `write_behind` commits (`0` DB pulls), adds `ELODIN_BF_BRIDGE={auto,pre-commit-native,pre-commit-python,post-step}`, `ELODIN_BF_WITNESS_PATH`, `ELODIN_BF_WITNESS_RAW`, and `ELODIN_BF_REPLAY`, and preserves all existing Package E race guidance modes (`RACE_GUIDANCE=truth`, `RACE_COURSE=single`, etc.).
- `examples/betaflight-sitl/benchmark.py`: reproducible paired 8 kHz harness (`python3 examples/betaflight-sitl/benchmark.py --sim-time 10.0`) measuring idle RT, 4x64 MiB memory-contended RT, and unpaced AFAP throughput across all three bridge modes under identical flight commands.
- `examples/betaflight-sitl/tests/test_pre_commit.py` and `test_c1_contracts.py`: unit, ABI, witness, and contract tests covering the Rust hook and Python migration.
- `examples/betaflight-sitl/README.md`: documents hook build (`python3 examples/betaflight-sitl/hook/build.py`), `ELODIN_BF_BRIDGE`, witness/replay flags, and benchmark usage.

## Before-and-After 8 kHz Benchmarks (Same Load)

Measured on Apple M5 Pro (`125 µs` 8 kHz tick budget), 10.0 s flights (`80,000` ticks total, `78,000` steady-state ticks after 2,000-tick warmup) against live Betaflight `2026.6.1`. All 9 runs passed identical takeoff verification (`takeoff_delta_m = 20.011 m`). Loaded runs execute alongside 4 concurrent `64 MiB` memory-bandwidth aggressors.

| Bridge Mode | Commit Mode | DB Pulls | Idle RT p50 / p95 (µs) | Loaded 4x64 MiB RT p50 / p95 (µs) | Loaded Max (µs) | Loaded Resets | Unpaced Throughput |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `post-step` (before) | `synchronous` | 78,002 | 54.4 / 158.1 | 99.8 / 163.5 | 2,162.0 | 24 | 15.0 kHz (1.88x) |
| `pre-commit-python` | `write_behind` | 0 | 51.3 / 141.4 | 92.9 / 151.3 | 853.6 | 0 | 8.2 kHz (1.02x) |
| `pre-commit-native` (after) | `write_behind` | 0 | 30.3 / 91.2 | 56.0 / 108.2 | 1,040.9 | 2 | 19.3 kHz (2.41x) |

Highlights:

- Under 4x64 MiB contention at 8 kHz, `post-step` exceeds the `125 µs` tick budget (`p95 = 163.5 µs`, `7,949.1 Hz`, `24` drift resets). `pre-commit-native` brings p95 inside budget at `108.2 µs` (`-33.8%` p95, `-51.8%` max tail, `0` DB pulls).
- On idle 8 kHz RT, `pre-commit-native` cuts mean hook latency by `41.8%` (`72.9 -> 42.3 µs`) and p95 by `42.3%` (`158.1 -> 91.2 µs`).
- Unpaced CI throughput rises `+28.4%` (`15.0 kHz -> 19.3 kHz`).

## Determinism Witness Finding in Upstream Betaflight

Enabling Elodin's BLAKE3 witness across two live 64,000-tick Betaflight `2026.6.1` runs surfaced a real upstream race inside Betaflight's SITL UDP layer:

- First divergence: tick `56,002` (`t = 7.00025 s`, right after the throttle step), channel `betaflight.motors`, byte `3` (`0x40` vs `0xc0`).
- Root cause: `betaflight/src/platform/SIMULATOR/sitl.c:104,516-562` unlocks `mainLoopLock` in `udpThread` (`9003`) while `udpRCThread` (`9004`) mutates RC state asynchronously with no happens-before barrier.
- Offline replay (`el.determinism.replay_hook`) verifies all `64,000` ticks (`16,640,000` bytes) at `93.23x` real time with `0` mismatches.

## Verification

- `pytest examples/betaflight-sitl/tests` (excluding 3 optional OpenCV gate-detector tests when `cv2` is absent): `549 passed`
- `cargo test --manifest-path examples/betaflight-sitl/hook/Cargo.toml`: all tests passed
- Live Package E race check (`RACE_GUIDANCE=truth RACE_COURSE=single`, 360,000 ticks at 8 kHz): PASS (`rms = 0.070990 m < 0.300 m`, `write_behind`, `0` DB pulls)
- Paired 9-run 8 kHz benchmark (`python3 examples/betaflight-sitl/benchmark.py --sim-time 10.0`): 9/9 PASS
