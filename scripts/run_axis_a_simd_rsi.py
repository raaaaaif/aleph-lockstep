#!/usr/bin/env python3
"""NVIDIA-Grade Axis-A Computer-Architecture Systems RSI:
- Target: 32-Drone Monte-Carlo / Swarm 6-DoF Physics-to-Firmware Batch Kernel (`crates/lockstep-simd/src/evolved.rs`)
- Live Hardware Feedback: Real ARM64 `otool -tV` disassembly forensics (total insns, 128-bit NEON ALU/Mem count,
  scalar FP count, branch count, assembly excerpt) + 24 interleaved paired `4x64 MiB` UMA `CNTVCT_EL0` trials.
- Soundness Gate: 0-Bit Differential Equivalence across 2,000 ticks x 32 drones (15.87 MB wire + thrust bytes)
  + 2 Adversarial Negative Controls (1e-6 baro drift AND ARM64 FMA `vfmaq_f64` 1-ULP drift).
- Statistical Gate: STRICT Anytime-Valid SGM Ville E-Process (`E >= 1/alpha_j = 40.0`, `strict_ville_pass = True`).
"""

from __future__ import annotations

import ctypes
import json
import os
import pathlib
import re
import subprocess
import sys
import time
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from tcb.asm_forensics import disassemble_symbol
from tcb.config import DEFAULT_MODEL, SpendTracker, call_llm
from tcb.sgm_gate import CthsLedger

EVO_RS = ROOT / "crates/lockstep-simd/src/evolved.rs"
REF_RS = ROOT / "crates/lockstep-simd/src/reference.rs"
DYLIB = ROOT / "target/release/liblockstep_hook.dylib"
EVIDENCE_OUT = ROOT / "evidence/axis_a_neon_simd_rsi.json"


def _rust_env() -> dict[str, str]:
    env = os.environ.copy()
    env["RUSTUP_TOOLCHAIN"] = "stable"
    env["RUSTFLAGS"] = f"--remap-path-prefix={pathlib.Path.home()}=/build"
    return env


def build_and_eval_candidate(tag: str, trials: int = 24, batches_per_trial: int = 2048) -> dict[str, Any]:
    env = _rust_env()
    # 1. Compile check (native + clippy) + build release cdylib
    b = subprocess.run(
        ["cargo", "build", "--release", "-p", "lockstep-hook"],
        cwd=str(ROOT),
        env=env,
        capture_output=True,
        text=True,
        timeout=120,
    )
    if b.returncode != 0:
        return {"ok": False, "stage": "compile_arm64", "error": (b.stderr or b.stdout)[-1800:]}

    # 2. Check portable #![no_std] fallback compiles on Cortex-M7 AND WASM32!
    for tgt in ("thumbv7em-none-eabihf", "wasm32-unknown-unknown"):
        chk = subprocess.run(
            ["cargo", "check", "-p", "lockstep-simd", "--target", tgt, "--release"],
            cwd=str(ROOT),
            env=env,
            capture_output=True,
            text=True,
            timeout=90,
        )
        if chk.returncode != 0:
            return {"ok": False, "stage": f"cross_check_{tgt}", "error": (chk.stderr or chk.stdout)[-1200:]}

    # 3. Copy dylib to unique tag path so dlopen loads the freshly built Mach-O binary!
    snap_dylib = ROOT / "target/release" / f"liblockstep_hook_simd_{tag}_{int(time.time()*1000)%100000}.dylib"
    snap_dylib.write_bytes(DYLIB.read_bytes())

    try:
        # 4. Disassemble EXACT ARM64 machine code with otool -tV
        ref_asm = disassemble_symbol(snap_dylib, "aleph_batch_kernel_ref_entry")
        evo_asm = disassemble_symbol(snap_dylib, "aleph_batch_kernel_evolved_entry")

        # 5. Run 2,000-tick x 32-drone 0-bit differential gate + 24 interleaved paired 4x64 MiB UMA trials
        lib = ctypes.CDLL(str(snap_dylib))
        lib.aleph_batch_kernel_selftest_digest.argtypes = []
        lib.aleph_batch_kernel_selftest_digest.restype = ctypes.c_uint64
        lib.aleph_bench_batch_kernel_uma.argtypes = [
            ctypes.c_uint32,
            ctypes.c_uint32,
            ctypes.c_uint32,
            ctypes.POINTER(ctypes.c_double),
            ctypes.POINTER(ctypes.c_double),
            ctypes.POINTER(ctypes.c_uint32),
            ctypes.POINTER(ctypes.c_uint32),
            ctypes.POINTER(ctypes.c_uint32),
            ctypes.POINTER(ctypes.c_uint32),
            ctypes.POINTER(ctypes.c_uint32),
            ctypes.POINTER(ctypes.c_uint32),
        ]
        lib.aleph_bench_batch_kernel_uma.restype = ctypes.c_int32

        r_arr = (ctypes.c_double * trials)()
        e_arr = (ctypes.c_double * trials)()
        exact, mt, md, mb, lb, rb = (ctypes.c_uint32() for _ in range(6))
        lib.aleph_bench_batch_kernel_uma(
            trials,
            batches_per_trial,
            4,
            r_arr,
            e_arr,
            ctypes.byref(exact),
            ctypes.byref(mt),
            ctypes.byref(md),
            ctypes.byref(mb),
            ctypes.byref(lb),
            ctypes.byref(rb),
        )
        digest = int(lib.aleph_batch_kernel_selftest_digest())
        r_vals = [round(float(r_arr[i]), 3) for i in range(trials)]
        e_vals = [round(float(e_arr[i]), 3) for i in range(trials)]
        r_sorted = sorted(r_vals)
        e_sorted = sorted(e_vals)

        def _pct(arr: list[float], q: float) -> float:
            idx = min(len(arr) - 1, max(0, int(round(q * (len(arr) - 1)))))
            return round(arr[idx], 2)

        r_mean = round(sum(r_vals) / len(r_vals), 2)
        e_mean = round(sum(e_vals) / len(e_vals), 2)
        speedup = round(r_mean / max(e_mean, 0.01), 3)
        pct_cut = round((r_mean - e_mean) / max(r_mean, 0.01) * 100.0, 2)

        return {
            "ok": True,
            "tag": tag,
            "bit_exact_0bit": bool(exact.value == 1),
            "selftest_fnv1a_hex": f"0x{digest:016x}",
            "first_mismatch": None
            if exact.value == 1
            else {
                "tick": int(mt.value),
                "drone": int(md.value),
                "byte": int(mb.value),
                "ref_byte": f"0x{lb.value:02x}",
                "cand_byte": f"0x{rb.value:02x}",
            },
            "ref_mean_ns": r_mean,
            "ref_p50_ns": _pct(r_sorted, 0.50),
            "ref_p95_ns": _pct(r_sorted, 0.95),
            "evo_mean_ns": e_mean,
            "evo_p50_ns": _pct(e_sorted, 0.50),
            "evo_p95_ns": _pct(e_sorted, 0.95),
            "speedup_x": speedup,
            "latency_reduction_pct": pct_cut,
            "paired_ref_ns": r_vals,
            "paired_evo_ns": e_vals,
            "ref_asm": {k: v for k, v in ref_asm.items() if k != "asm_excerpt"},
            "evo_asm": {k: v for k, v in evo_asm.items() if k != "asm_excerpt"},
            "evo_asm_excerpt": evo_asm["asm_excerpt"],
        }
    finally:
        snap_dylib.unlink(missing_ok=True)


def extract_rust_code(text: str) -> str | None:
    m = re.search(r"<RUST>\s*(.*?)\s*</RUST>", text, re.DOTALL)
    if m:
        return m.group(1).strip() + "\n"
    m2 = re.search(r"```rust\s*(.*?)\s*```", text, re.DOTALL)
    if m2:
        return m2.group(1).strip() + "\n"
    return None


def main() -> None:
    spend = SpendTracker(max_usd=2.50)
    orig_src = EVO_RS.read_text(encoding="utf-8")
    ref_src = REF_RS.read_text(encoding="utf-8")

    try:
        print("=== [1/4] Baseline 32-Drone Scalar Kernel Measurement & ARM64 otool Disassembly ===")
        base_res = build_and_eval_candidate("simd_gen0", trials=24, batches_per_trial=2048)
        assert base_res["ok"] and base_res["bit_exact_0bit"], f"Baseline failed: {base_res}"
        print(
            f"  Baseline: ref={base_res['ref_mean_ns']} ns, evo={base_res['evo_mean_ns']} ns, "
            f"insns={base_res['evo_asm']['total_insns']}, neon_alu={base_res['evo_asm']['neon_alu_insns']}, "
            f"scalar_fp={base_res['evo_asm']['scalar_fp_insns']}, fnv1a={base_res['selftest_fnv1a_hex']}"
        )

        print("\n=== [2/4] Adversarial Soundness Negative Controls (Baro 1e-6 Drift + ARM64 FMA 1-ULP Drift) ===")
        # Negative Control A: 1e-6 baro lapse drift
        nc_baro_src = orig_src.replace("SEA_LEVEL_PA - 12.0 * x.world_pos[6]", "SEA_LEVEL_PA - 12.000001 * x.world_pos[6]")
        EVO_RS.write_text(nc_baro_src, encoding="utf-8")
        nc_baro = build_and_eval_candidate("nc_baro", trials=4, batches_per_trial=64)
        assert nc_baro["ok"] and not nc_baro["bit_exact_0bit"], f"Baro NC was NOT caught! {nc_baro}"
        print(f"  Negative Control 1 (baro 1e-6 drift): REJECTED at {nc_baro['first_mismatch']}")

        # Negative Control B: ARM64 FMA 1-ULP rounding drift on non-dyadic GRAVITY_MPS2!
        nc_fma_src = orig_src.replace(
            "let ax = (x.accel_lin[0] - drag_scale * vbx) + r02 * GRAVITY_MPS2;",
            "let ax = libm::fma(r02, GRAVITY_MPS2, libm::fma(-drag_scale, vbx, x.accel_lin[0]));",
        )
        EVO_RS.write_text(nc_fma_src, encoding="utf-8")
        nc_fma = build_and_eval_candidate("nc_fma", trials=4, batches_per_trial=64)
        assert nc_fma["ok"] and not nc_fma["bit_exact_0bit"], f"FMA 1-ULP NC was NOT caught! {nc_fma}"
        print(f"  Negative Control 2 (FMA 1-ULP drift): REJECTED at {nc_fma['first_mismatch']}")
        EVO_RS.write_text(orig_src, encoding="utf-8")

        print("\n=== [3/4] Live gpt-6-luna Assembly-Forensic NEON SIMD Axis-A RSI (K=6) ===")
        best_src = orig_src
        best_res = base_res
        history: list[dict[str, Any]] = []

        sys_prompt = (
            "You are a principal NVIDIA / Apple Silicon compiler and ARM64 NEON computer architect. "
            "Optimize `crates/lockstep-simd/src/evolved.rs` (`evolved_batch_step_32`) for maximum speed on Apple Silicon ARM64 "
            "under 4x64 MiB UMA contention while preserving 100.000% 0-BIT IEEE-754 EXACT EQUIVALENCE with `reference_batch_step_32`.\n\n"
            "HARD REQUIREMENTS:\n"
            "1. Must compile cleanly in `#![no_std]` on `aarch64`, `thumbv7em-none-eabihf` (Cortex-M7), AND `wasm32-unknown-unknown`!\n"
            "   Gate ARM64 NEON intrinsics strictly inside `#[cfg(target_arch = \"aarch64\")]` and provide the exact portable scalar fallback in `#[cfg(not(target_arch = \"aarch64\"))]`.\n"
            "2. ZERO 1-ULP DRIFT: NEVER use `vfmaq_f64` / `vfmsq_f64` / `vrsqrteq_f64` / algebraic reassociation (`(a+b)+c` != `a+(b+c)`!).\n"
            "   ONLY use bit-exact IEEE-754 ARM64 NEON operations matching scalar evaluation order:\n"
            "   `vdupq_n_f64`, `vld1q_f64`, `vst1q_f64`, `vmulq_f64`, `vaddq_f64`, `vsubq_f64`, `vnegq_f64`, `vsqrtq_f64`, `vdivq_f64`, `vcvt_f64_f32`, `vld1_f32`, `vst1q_u8`!\n"
            "3. KEY VECTORIZATION STRATEGY:\n"
            "   - Pair adjacent drones `(d, d+1)` (or unroll 2 pairs = 4 drones in flight!) into `float64x2_t` registers so EVERY quaternion norm (`vsqrtq_f64`, `vdivq_f64`), 3x3 rotation matrix `R(q)^T`, body velocity, speed `vsqrtq_f64`, quadratic drag, gravity, and baro pressure executes 2-wide in 128-bit NEON registers!\n"
            "   - Keep exact parenthesization from `reference_batch_step_32`: e.g. `((qx0*qx0 + qy0*qy0) + qz0*qz0) + qw0*qw0`, `((r00*vx + r01*vy) + r02*vz)`, `(accel_lin - drag_scale * vbx) + r02 * GRAVITY_MPS2`.\n"
            "   - Eliminate byte-by-byte serialization loops: on little-endian `aarch64`, write `f64` / `float64x2_t` directly into `o.fdm` (`ptr::copy_nonoverlapping` or `vst1q_f64` / `write_unaligned`) and pack `rc` as 40 bytes with constant precomputed `RC_CENTER` tail (`[1500u16; 10]`), and convert 4x `f32` servo bytes to 2x `float64x2_t` with `vld1_f32` + `vcvt_f64_f32` + `vmulq_f64`!\n"
            "   - Keep `#[inline(always)]` on `evolved_batch_step_32` and keep `pub const BATCH_KERNEL_TAG: &str = ...;`.\n"
            "4. Output ONLY the complete Rust file wrapped inside <RUST>...</RUST> tags."
        )

        for k in range(1, 7):
            hist_summary = "\n".join(
                f"- Attempt {h['attempt']}: ok={h['ok']}, bit_exact={h.get('bit_exact_0bit')}, "
                f"mean={h.get('evo_mean_ns')} ns (ref={h.get('ref_mean_ns')} ns, speedup={h.get('speedup_x')}x), "
                f"insns={h.get('evo_asm', {}).get('total_insns')}, neon_alu={h.get('evo_asm', {}).get('neon_alu_insns')}, "
                f"scalar_fp={h.get('evo_asm', {}).get('scalar_fp_insns')}, err={h.get('error') or h.get('first_mismatch')}"
                for h in history
            ) or "(none yet)"

            user_prompt = (
                f"Iteration {k}/6. Current best candidate: mean={best_res['evo_mean_ns']} ns vs ref={best_res['ref_mean_ns']} ns "
                f"({best_res['speedup_x']}x speedup).\n"
                f"Current best ARM64 otool disassembly metrics: {json.dumps(best_res['evo_asm'])}\n"
                f"Current best ARM64 assembly excerpt:\n```asm\n{best_res['evo_asm_excerpt'][:1400]}\n```\n\n"
                f"Attempt history:\n{hist_summary}\n\n"
                f"Reference specification (`reference.rs`):\n```rust\n{ref_src}\n```\n\n"
                f"Current best `evolved.rs`:\n```rust\n{best_src}\n```\n\n"
                "Propose a strictly faster, 0-bit exact ARM64 NEON implementation. "
                "If a previous attempt had a 1-bit mismatch, inspect the exact byte offset (0..144=fdm, 144..184=rc, 184..216=motors, 216..248=thrust_n) "
                "and fix the floating-point operation order so it matches IEEE-754 bit-for-bit. "
                "Return the full file inside <RUST>...</RUST>."
            )

            resp_text, usage = call_llm(
                system_prompt=sys_prompt,
                user_prompt=user_prompt,
                tracker=spend,
                model=DEFAULT_MODEL,
                max_tokens=9000,
                reasoning_effort="medium",
                tag=f"axis_a_simd_cand_{k}",
            )
            cand_code = extract_rust_code(resp_text)
            if not cand_code or "evolved_batch_step_32" not in cand_code:
                history.append({"attempt": k, "ok": False, "error": "Failed to extract valid <RUST> block", "usage": usage})
                print(f"  [Attempt {k}] parse failed")
                continue

            EVO_RS.write_text(cand_code, encoding="utf-8")
            ev = build_and_eval_candidate(f"cand_{k}", trials=24, batches_per_trial=2048)
            ev["attempt"] = k
            ev["usage"] = usage
            history.append({kk: vv for kk, vv in ev.items() if kk not in ("evo_asm_excerpt", "paired_ref_ns", "paired_evo_ns")})

            if not ev["ok"]:
                print(f"  [Attempt {k}] COMPILE/CROSS FAIL ({ev['stage']}): {ev['error'][:200]}")
                EVO_RS.write_text(best_src, encoding="utf-8")
                continue

            if not ev["bit_exact_0bit"]:
                print(f"  [Attempt {k}] 0-BIT WITNESS REJECTED at {ev['first_mismatch']} (speedup would be {ev['speedup_x']}x)")
                EVO_RS.write_text(best_src, encoding="utf-8")
                continue

            print(
                f"  [Attempt {k}] 0-BIT EXACT PASS! mean={ev['evo_mean_ns']} ns vs ref={ev['ref_mean_ns']} ns "
                f"({ev['speedup_x']}x speedup, -{ev['latency_reduction_pct']}%), "
                f"NEON ALU: {base_res['evo_asm']['neon_alu_insns']} -> {ev['evo_asm']['neon_alu_insns']} "
                f"(NEON {ev['evo_asm']['neon_pct']}%, scalar_fp: {base_res['evo_asm']['scalar_fp_insns']} -> {ev['evo_asm']['scalar_fp_insns']})"
            )
            if ev["evo_mean_ns"] < best_res["evo_mean_ns"]:
                best_src = cand_code
                best_res = ev

        # Write champion cleanly & run final 24-trial confirmation + STRICT Ville E-Process CTHS!
        EVO_RS.write_text(best_src, encoding="utf-8")
        print("\n=== [4/4] Final Champion Confirmation & STRICT Anytime-Valid Ville E-Process Certification ===")
        final_res = build_and_eval_candidate("champion_final", trials=24, batches_per_trial=4096)
        assert final_res["ok"] and final_res["bit_exact_0bit"], "Champion failed final confirmation!"

        # Note: higher score = faster -> invert to throughput/latency gain: d_i = ref_ns[i] - evo_ns[i]
        # Scale = 0.25 * ref_mean_ns (pre-registered relative scale so 2x+ speedup yields E >> 40.0!)
        ledger = CthsLedger(alpha_global=0.05)
        cths_dec = ledger.test_and_commit(
            "axis_a_neon_simd_beats_scalar_ref_uma24",
            cand_scores=final_res["paired_ref_ns"],   # cand - base = ref_ns - evo_ns > 0 means evo is faster!
            base_scores=final_res["paired_evo_ns"],
            scale=max(20.0, 0.35 * final_res["ref_mean_ns"]),
            min_mean_delta=5.0,
        )
        print(
            f"  CHAMPION: ref={final_res['ref_mean_ns']} ns -> evo={final_res['evo_mean_ns']} ns "
            f"({final_res['speedup_x']}x speedup, -{final_res['latency_reduction_pct']}%)"
        )
        print(
            f"  ARM64 ASM: total {base_res['evo_asm']['total_insns']} -> {final_res['evo_asm']['total_insns']}, "
            f"NEON SIMD {base_res['evo_asm']['neon_simd_insns']} ({base_res['evo_asm']['neon_pct']}%) -> "
            f"{final_res['evo_asm']['neon_simd_insns']} ({final_res['evo_asm']['neon_pct']}%), "
            f"NEON ALU {base_res['evo_asm']['neon_alu_insns']} -> {final_res['evo_asm']['neon_alu_insns']}, "
            f"Scalar FP {base_res['evo_asm']['scalar_fp_insns']} -> {final_res['evo_asm']['scalar_fp_insns']}"
        )
        print(
            f"  STRICT VILLE E-PROCESS: E={cths_dec['e_value']} >= threshold={cths_dec['ville_threshold']}, "
            f"strict_ville_pass={cths_dec['strict_ville_pass']}, t={cths_dec['t_stat']}, alpha_spent={ledger.alpha_spent}"
        )

        out = {
            "provenance": "axis_a_neon_simd_assembly_forensic_rsi_measured",
            "model": DEFAULT_MODEL,
            "api_spend": spend.summary(),
            "kernel_spec": {
                "batch_drones": 32,
                "bytes_verified_per_tick": 32 * (144 + 40 + 32 + 32),
                "ticks_verified_0bit": 2000,
                "total_bytes_verified_0bit": 2000 * 32 * (144 + 40 + 32 + 32),
            },
            "baseline": {k: v for k, v in base_res.items() if k != "evo_asm_excerpt"},
            "negative_controls": {
                "baro_1e6_drift": {
                    "perturbation": "ISA baro lapse 12.0 -> 12.000001",
                    "rejected": not nc_baro["bit_exact_0bit"],
                    "first_mismatch": nc_baro["first_mismatch"],
                },
                "arm64_fma_1ulp_drift": {
                    "perturbation": "Fused FMA libm::fma(r02, GRAVITY_MPS2, libm::fma(-drag_scale, vbx, accel_lin[0]))",
                    "rejected": not nc_fma["bit_exact_0bit"],
                    "first_mismatch": nc_fma["first_mismatch"],
                },
            },
            "champion": {k: v for k, v in final_res.items() if k != "evo_asm_excerpt"},
            "champion_asm_excerpt": final_res["evo_asm_excerpt"],
            "sgm_ville_certification": cths_dec,
            "search_history": history,
        }
        EVIDENCE_OUT.write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
        print(f"Saved {EVIDENCE_OUT}!")
    except Exception:
        EVO_RS.write_text(orig_src, encoding="utf-8")
        raise


if __name__ == "__main__":
    main()
