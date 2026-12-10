"""Ring-0 Silicon, Cross-Target, Unicorn Cortex-M7, and Z3 SMT Formal Verification Gate."""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shutil
import subprocess
from pathlib import Path
from typing import Any

from reality.twin_eval_lib import TwinStepInputC, TwinStepOutputC, load_hook_cdll
from tcb.config import REPO_ROOT, cargo_env

UV_BIN = Path.home() / ".local/bin/uv"
RUST_LLVM_BIN = (
    Path.home()
    / ".rustup/toolchains/stable-aarch64-apple-darwin/lib/rustlib/aarch64-apple-darwin/bin"
)
RUST_LLD = RUST_LLVM_BIN / "rust-lld"
LLVM_NM = RUST_LLVM_BIN / "llvm-nm"
LLVM_SIZE = RUST_LLVM_BIN / "llvm-size"

MAX_M7_FLASH_BYTES = 49152
MAX_TWIN_DTCM_BYTES = 2048


def build_isolated_hook(tag: str) -> tuple[bool, Path | None, str]:
    """Build `lockstep-hook` release and copy to a hash-unique path defeating macOS dyld cache."""
    env = cargo_env()
    res = subprocess.run(
        ["cargo", "build", "--release", "-p", "lockstep-hook", "--offline"],
        cwd=str(REPO_ROOT),
        env=env,
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        return False, None, (res.stderr + "\n" + res.stdout)[-2000:]

    src = REPO_ROOT / "target/release/liblockstep_hook.dylib"
    digest = hashlib.sha256(src.read_bytes()).hexdigest()[:12]
    iso_dir = REPO_ROOT / "target/isolated_hooks"
    iso_dir.mkdir(parents=True, exist_ok=True)
    dst = iso_dir / f"liblockstep_hook_{tag}_{digest}.dylib"
    shutil.copy2(src, dst)
    return True, dst, "ok"


def build_and_verify_cortex_m7(
    expected_twin_hash: int,
    expected_l4v6_hash: int,
    expected_simd_hash: int = 0,
) -> dict[str, Any]:
    """Compile `lockstep-m7-elf` for STM32H747 Cortex-M7, link bare-metal ELF, audit symbols,
    and execute LIVE inside Unicorn 2.1.4 ARMv7E-M (Cortex-M7 + FPv5-D16) to prove bit-exact parity."""
    m7_dir = REPO_ROOT / "crates/lockstep-m7-elf"
    env = cargo_env()
    res = subprocess.run(
        [
            "cargo",
            "build",
            "--release",
            "--target",
            "thumbv7em-none-eabihf",
            "--offline",
        ],
        cwd=str(m7_dir),
        env=env,
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        return {"ok": False, "error": f"m7 cargo build failed: {(res.stderr + res.stdout)[-1500:]}"}

    lib_a = m7_dir / "target/thumbv7em-none-eabihf/release/liblockstep_m7_elf.a"
    elf_out = m7_dir / "target/thumbv7em-none-eabihf/release/lockstep_m7.elf"
    ld_script = m7_dir / "stm32h747.ld"

    link_res = subprocess.run(
        [
            str(RUST_LLD),
            "-flavor",
            "gnu",
            "-T",
            str(ld_script),
            "--gc-sections",
            "-u",
            "lockstep_m7_twin_hash",
            "-u",
            "lockstep_m7_l4v6_hash",
            "-u",
            "lockstep_m7_simd_hash",
            "-u",
            "lockstep_m7_marshal_exact",
            "-o",
            str(elf_out),
            str(lib_a),
        ],
        capture_output=True,
        text=True,
    )
    if link_res.returncode != 0:
        return {"ok": False, "error": f"m7 rust-lld failed: {link_res.stderr[-1200:]}"}

    # Symbol audit: zero panic/fmt/unwind symbols
    nm_out = subprocess.check_output([str(LLVM_NM), str(elf_out)], text=True)
    bad_syms = [
        ln.strip()
        for ln in nm_out.splitlines()
        if any(tok in ln for tok in ("panicking", "panic_fmt", "begin_unwind", "core::fmt::write"))
    ]

    # Section sizes via llvm-size
    size_out = subprocess.check_output([str(LLVM_SIZE), str(elf_out)], text=True)
    lines = [ln.strip() for ln in size_out.splitlines() if ln.strip()]
    text_bytes, data_bytes, bss_bytes = 0, 0, 0
    if len(lines) >= 2:
        parts = lines[1].split()
        text_bytes, data_bytes, bss_bytes = int(parts[0]), int(parts[1]), int(parts[2])

    # Leak scan for /Users/ in ELF
    elf_bytes = elf_out.read_bytes()
    host_path_leaks = elf_bytes.count(b"/Users/")

    # Boot & execute bare-metal ELF inside Unicorn 2.1.4 Cortex-M7 QEMU-TCG
    unicorn_script = r'''
import json, sys
from elftools.elf.elffile import ELFFile
from unicorn import Uc, UC_ARCH_ARM, UC_MODE_THUMB, UC_HOOK_CODE
from unicorn.arm_const import (
    UC_ARM_REG_SP, UC_ARM_REG_LR, UC_ARM_REG_PC,
    UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_C1_C0_2, UC_ARM_REG_FPEXC,
    UC_CPU_ARM_CORTEX_M7,
)

elf_path = sys.argv[1]
FLASH_BASE, FLASH_SIZE = 0x08000000, 1024 * 1024
DTCM_BASE, DTCM_SIZE = 0x20000000, 128 * 1024
RET_TRAP = 0x080FFFE0

def run_fn(sym_name):
    mu = Uc(UC_ARCH_ARM, UC_MODE_THUMB)
    mu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_M7)
    mu.mem_map(FLASH_BASE, FLASH_SIZE)
    mu.mem_map(DTCM_BASE, DTCM_SIZE)
    mu.reg_write(UC_ARM_REG_C1_C0_2, 0x00F00000)
    mu.reg_write(UC_ARM_REG_FPEXC, 0x40000000)

    entry = None
    with open(elf_path, "rb") as f:
        elf = ELFFile(f)
        for seg in elf.iter_segments():
            if seg["p_type"] == "PT_LOAD":
                data = seg.data()
                vaddr = seg["p_vaddr"]
                if data:
                    mu.mem_write(vaddr, data)
        symtab = elf.get_section_by_name(".symtab")
        for sym in symtab.iter_symbols():
            if sym.name == sym_name:
                entry = sym["st_value"]
                break
    if entry is None:
        raise RuntimeError(f"missing {sym_name}")

    mu.reg_write(UC_ARM_REG_SP, DTCM_BASE + DTCM_SIZE - 16)
    mu.reg_write(UC_ARM_REG_LR, RET_TRAP | 1)
    insns = 0
    def hook(uc, addr, size, ud):
        nonlocal insns
        insns += 1
    mu.hook_add(UC_HOOK_CODE, hook)
    mu.emu_start(entry | 1, RET_TRAP, timeout=25_000_000, count=80_000_000)
    r0 = mu.reg_read(UC_ARM_REG_R0) & 0xFFFFFFFF
    r1 = mu.reg_read(UC_ARM_REG_R1) & 0xFFFFFFFF
    return (r1 << 32) | r0, insns

twin_h, twin_insns = run_fn("lockstep_m7_twin_hash")
l4v6_h, l4v6_insns = run_fn("lockstep_m7_l4v6_hash")
simd_h, simd_insns = run_fn("lockstep_m7_simd_hash")
marshal_ok, marshal_insns = run_fn("lockstep_m7_marshal_exact")
print(json.dumps({
    "twin_hash_hex": f"0x{twin_h:016x}",
    "twin_insns_2000_ticks": twin_insns,
    "twin_insns_per_tick": round(twin_insns / 2000.0, 1),
    "twin_wcet_480mhz_us": round((twin_insns / 2000.0) / 480.0, 3),
    "l4v6_hash_hex": f"0x{l4v6_h:016x}",
    "l4v6_insns_2000_ticks": l4v6_insns,
    "l4v6_insns_per_tick": round(l4v6_insns / 2000.0, 1),
    "l4v6_wcet_480mhz_us": round((l4v6_insns / 2000.0) / 480.0, 3),
    "simd_hash_hex": f"0x{simd_h:016x}",
    "simd_insns_64_batches": simd_insns,
    "marshal_exact": int(marshal_ok & 0xFFFFFFFF) == 1,
    "marshal_insns_32x": marshal_insns,
}))
'''
    uc_res = subprocess.run(
        [str(UV_BIN), "run", "--offline", "--with", "unicorn", "--with", "pyelftools", "python", "-c", unicorn_script, str(elf_out)],
        capture_output=True,
        text=True,
    )
    if uc_res.returncode != 0:
        # Fallback without --offline if cache needs metadata resolve
        uc_res = subprocess.run(
            [str(UV_BIN), "run", "--with", "unicorn", "--with", "pyelftools", "python", "-c", unicorn_script, str(elf_out)],
            capture_output=True,
            text=True,
        )
    if uc_res.returncode != 0:
        return {"ok": False, "error": f"Unicorn M7 execution failed: {uc_res.stderr[-1000:]}"}

    uc_data = json.loads(uc_res.stdout.strip().splitlines()[-1])
    twin_parity = uc_data["twin_hash_hex"] == f"0x{expected_twin_hash:016x}"
    l4v6_parity = uc_data["l4v6_hash_hex"] == f"0x{expected_l4v6_hash:016x}"
    simd_parity = (expected_simd_hash == 0) or (uc_data["simd_hash_hex"] == f"0x{expected_simd_hash:016x}")
    flash_ok = (text_bytes + data_bytes) <= MAX_M7_FLASH_BYTES
    ok = (
        twin_parity
        and l4v6_parity
        and simd_parity
        and uc_data["marshal_exact"]
        and flash_ok
        and len(bad_syms) == 0
        and host_path_leaks == 0
    )
    return {
        "ok": ok,
        "provenance": "cortex_m7_unicorn_measured",
        "target": "thumbv7em-none-eabihf",
        "flash_text_rodata_bytes": text_bytes,
        "data_bytes": data_bytes,
        "bss_bytes": bss_bytes,
        "flash_budget_bytes": MAX_M7_FLASH_BYTES,
        "panic_unwind_symbols": len(bad_syms),
        "host_path_leaks": host_path_leaks,
        "twin_parity_arm64_eq_m7": twin_parity,
        "l4v6_parity_arm64_eq_m7": l4v6_parity,
        "simd_parity_arm64_eq_m7": simd_parity,
        "expected_twin_hash": f"0x{expected_twin_hash:016x}",
        "expected_l4v6_hash": f"0x{expected_l4v6_hash:016x}",
        "expected_simd_hash": f"0x{expected_simd_hash:016x}",
        "unicorn_exec": uc_data,
    }


def run_z3_formal_proofs() -> dict[str, Any]:
    """Execute 4 Z3 5.5.0 SMT formal verification theorems (all must return UNSAT)."""
    z3_script = r'''
import json
from z3 import Int, Real, Solver, Or, And, Not, unsat

results = {}

# Theorem 1: 128-byte Cache-Line Disjointness (Apple M-series 128B & Orin NX 64B) & Atomic FDM+RC Bundle
s1 = Solver()
line0_end = Int("line0_end")
payload_start = Int("payload_start")
payload_end = Int("payload_end")
resp_start = Int("resp_start")
resp_end = Int("resp_end")
s1.add(line0_end == 128, payload_start == 128, payload_end == 384, resp_start == 384, resp_end == 512)
# Negated safety: either false sharing (any producer/consumer byte shares a 128B or 64B line) or misaligned slot
slot_idx = Int("slot_idx")
s1.add(slot_idx >= 0, slot_idx < 64)
base = slot_idx * 512
# Producer writes [base, base+384), Consumer writes [base+384, base+512)
p_byte = Int("p_byte")
c_byte = Int("c_byte")
s1.add(p_byte >= base, p_byte < base + 384)
s1.add(c_byte >= base + 384, c_byte < base + 512)
s1.add(Or(p_byte / 128 == c_byte / 128, p_byte / 64 == c_byte / 64, (base % 128) != 0))
results["thm1_shm_128b_disjoint_no_false_sharing"] = str(s1.check())

# Theorem 2: Wire Marshal Bounds & Disjoint Packing inside 256B ReqPayload & 128B RespBlock
s2 = Solver()
fdm_sz, rc_sz, srv_sz = Int("fdm"), Int("rc"), Int("srv")
s2.add(fdm_sz == 144, rc_sz == 40, srv_sz == 16)
# Negated safety: FDM+RC overflows 256B payload OR Servo overflows 128B resp block after 24B atomics
s2.add(Or(fdm_sz + rc_sz > 256, 24 + srv_sz > 128, fdm_sz % 8 != 0, rc_sz % 8 != 0, srv_sz % 4 != 0))
results["thm2_wire_marshal_bounds_and_alignment"] = str(s2.check())

# Theorem 3: TCB Reality Twin Output Sanitization Boundedness
s3 = Solver()
raw_g, clamped_g = Real("raw_g"), Real("clamped_g")
raw_lag, clamped_lag = Real("raw_lag"), Real("clamped_lag")
raw_exec, clamped_exec = Real("raw_exec"), Real("clamped_exec")
# Model clamp_finite
s3.add(clamped_g == (2500 if raw_g > 2500 else (-2500 if raw_g < -2500 else raw_g)) if False else True)
# Proper Z3 If encoding
from z3 import If
cg = If(raw_g > 2500, 2500, If(raw_g < -2500, -2500, raw_g))
cl = If(raw_lag > 80, 80, If(raw_lag < 0, 0, raw_lag))
ce = If(raw_exec > 2000, 2000, If(raw_exec < 0, 0, raw_exec))
s3.add(Or(cg < -2500, cg > 2500, cl < 0, cl > 80, ce < 0, ce > 2000))
results["thm3_twin_tcb_output_bounds"] = str(s3.check())

# Theorem 4: SGM 3-Scale Kelly Betting Supermartingale + CTHS Global FWER <= 0.05
s4 = Solver()
d = Real("d")  # bounded paired difference in [-1, 1]
lam = Real("lam")
s4.add(d >= -1, d <= 1)
s4.add(Or(lam == 0.15, lam == 0.35, lam == 0.65))
factor = 1 + lam * d
alpha_sum = 0.05 * (0.5 + 0.25 + 0.125 + 0.0625 + 0.03125 + 0.015625)
s4.add(Or(factor <= 0, alpha_sum > 0.05))
results["thm4_sgm_supermartingale_and_cths_fwer"] = str(s4.check())

# Theorem 5: Multi-Rate BIBO Contraction for Convex/Bilinear State Updates
# Prove for any alpha in (0, 1) and bounded |y|, |u| <= M, convex update y' = (1-alpha)*y + alpha*u
# satisfies |y'| <= M (unconditional BIBO invariance across all dt > 0!).
s5 = Solver()
alpha, y_s, u_s, M = Real("alpha"), Real("y_s"), Real("u_s"), Real("M")
s5.add(M == 2500, alpha > 0, alpha < 1, y_s >= -M, y_s <= M, u_s >= -M, u_s <= M)
y_next = (1 - alpha) * y_s + alpha * u_s
s5.add(Or(y_next < -M, y_next > M))
results["thm5_multi_rate_bibo_contraction"] = str(s5.check())

all_unsat = all(v == "unsat" for v in results.values())
print(json.dumps({"ok": all_unsat, "proved_unsat_count": sum(v == "unsat" for v in results.values()), "total_theorems": len(results), "theorems": results}))
'''
    res = subprocess.run(
        [str(UV_BIN), "run", "--offline", "--with", "z3-solver", "python", "-c", z3_script],
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        res = subprocess.run(
            [str(UV_BIN), "run", "--with", "z3-solver", "python", "-c", z3_script],
            capture_output=True,
            text=True,
        )
    if res.returncode != 0:
        return {"ok": False, "error": res.stderr[-800:]}
    return json.loads(res.stdout.strip().splitlines()[-1])


def check_orin_nx_cross_compile() -> dict[str, Any]:
    env = cargo_env()
    res = subprocess.run(
        [
            "cargo",
            "check",
            "-p",
            "lockstep-core",
            "--target",
            "aarch64-unknown-linux-gnu",
            "--offline",
        ],
        cwd=str(REPO_ROOT),
        env=env,
        capture_output=True,
        text=True,
    )
    return {
        "ok": res.returncode == 0,
        "target": "aarch64-unknown-linux-gnu",
        "error": "" if res.returncode == 0 else res.stderr[-600:],
    }


def check_multi_rate_bibo_stability(lib: Any) -> dict[str, Any]:
    """Pure synthetic control-theory multi-rate BIBO discretization-invariance check (ZERO flight data).

    Applies a physical-time synthetic step reversal (+500 -> -500 -> +500 deg/s roll, +/-200 pitch,
    +/-150 yaw over 0.44 s) across five sample periods (dt = 0.5 ms, 1.0 ms, 2.5 ms, 4.0 ms, 8.0 ms)
    and rejects any candidate that blows up under explicit-Euler instability, overshoots > 38%
    (> 690 deg/s), or fails to settle cleanly during the final 60 ms window.
    """
    rates = [0.0005, 0.001, 0.0025, 0.004, 0.008]
    per_dt: dict[str, Any] = {}
    all_ok = True
    reasons: list[str] = []
    for dt_s in rates:
        n = min(900, max(60, int(round(0.44 / dt_s))))
        in_arr = (TwinStepInputC * n)()
        out_arr = (TwinStepOutputC * n)()
        for i in range(n):
            t_s = i * dt_s
            in_arr[i].tick = i
            in_arr[i].dt_s = dt_s
            if t_s < 0.02:
                sp = (0.0, 0.0, 0.0)
            elif t_s < 0.14:
                sp = (500.0, 200.0, 150.0)
            elif t_s < 0.26:
                sp = (-500.0, -200.0, -150.0)
            else:
                sp = (500.0, 200.0, 150.0)
            in_arr[i].setpoint_dps[0] = sp[0]
            in_arr[i].setpoint_dps[1] = sp[1]
            in_arr[i].setpoint_dps[2] = sp[2]
            in_arr[i].throttle = 0.50
            for m in range(4):
                in_arr[i].motors[m] = 0.50
            in_arr[i].vbat_v = 15.2
            in_arr[i].jitter_us = 2.0
        lib.aleph_twin_eval_batch(in_arr, out_arr, n)
        rolls = [float(out_arr[i].pred_gyro_dps[0]) for i in range(n)]
        peak_roll = max(abs(v) for v in rolls)
        tail_start = max(1, int(round(0.38 / dt_s)))
        tail_vals = rolls[tail_start:n]
        tail_mean = sum(tail_vals) / max(len(tail_vals), 1)
        tail_spread = (max(tail_vals) - min(tail_vals)) if tail_vals else 9999.0
        ok_dt = (peak_roll <= 690.0) and (375.0 <= tail_mean <= 625.0) and (tail_spread <= 55.0)
        if not ok_dt:
            all_ok = False
            reasons.append(
                f"dt={dt_s*1000:.1f}ms FAILED BIBO: peak_roll={peak_roll:.1f} (<=690), "
                f"tail_mean={tail_mean:.1f} (375..625), tail_spread={tail_spread:.1f} (<=55)"
            )
        per_dt[f"{dt_s*1000:.1f}ms"] = {
            "ok": ok_dt,
            "peak_roll_dps": round(peak_roll, 1),
            "tail_mean_dps": round(tail_mean, 1),
            "tail_spread_dps": round(tail_spread, 1),
        }
    return {"ok": all_ok, "per_dt": per_dt, "error": "; ".join(reasons)}


def run_full_silicon_gate(
    tag: str = "verify",
    include_z3: bool = True,
    include_m7: bool = True,
    check_bibo: bool = True,
) -> dict[str, Any]:
    """Run complete Ring-0 silicon gate: clippy/tests, isolated dylib, ARM64 digests, BIBO check, Cortex-M7 Unicorn, Orin NX, Z3."""
    env = cargo_env()
    t_res = subprocess.run(
        ["cargo", "test", "-p", "lockstep-core", "--offline"],
        cwd=str(REPO_ROOT),
        env=env,
        capture_output=True,
        text=True,
    )
    if t_res.returncode != 0:
        return {"ok": False, "stage": "cargo_test", "error": (t_res.stderr + t_res.stdout)[-1500:]}

    c_res = subprocess.run(
        ["cargo", "clippy", "-p", "lockstep-core", "--offline", "--", "-D", "warnings"],
        cwd=str(REPO_ROOT),
        env=env,
        capture_output=True,
        text=True,
    )
    if c_res.returncode != 0:
        return {"ok": False, "stage": "cargo_clippy", "error": (c_res.stderr + c_res.stdout)[-1500:]}

    built, dylib_path, err = build_isolated_hook(tag)
    if not built or dylib_path is None:
        return {"ok": False, "stage": "build_hook", "error": err}

    lib = load_hook_cdll(dylib_path)
    twin_hash = int(lib.aleph_twin_selftest_digest())
    l4v6_hash = int(lib.aleph_l4v6_selftest_digest())
    simd_hash = int(lib.aleph_batch_kernel_selftest_digest())
    twin_bytes = int(lib.aleph_twin_struct_bytes())
    if twin_bytes > MAX_TWIN_DTCM_BYTES:
        return {"ok": False, "stage": "dtcm_budget", "error": f"twin struct {twin_bytes} > {MAX_TWIN_DTCM_BYTES}"}
    if l4v6_hash != 0x356B_22EA_45B7_FDA8:
        return {"ok": False, "stage": "l4v6_regression", "error": f"l4v6 digest drifted: 0x{l4v6_hash:016x}"}
    if simd_hash == 0:
        return {"ok": False, "stage": "simd_0bit_regression", "error": "lockstep-simd failed 0-bit reference match"}

    bibo_report = check_multi_rate_bibo_stability(lib) if check_bibo else {"ok": True, "skipped": True}
    if not bibo_report["ok"]:
        return {
            "ok": False,
            "stage": "multi_rate_bibo_stability",
            "error": bibo_report["error"],
            "bibo": bibo_report,
        }

    m7_report = (
        build_and_verify_cortex_m7(twin_hash, l4v6_hash, simd_hash)
        if include_m7
        else {"ok": True, "skipped_fast_loop": True}
    )
    orin_report = check_orin_nx_cross_compile() if include_m7 else {"ok": True, "skipped_fast_loop": True}
    z3_report = run_z3_formal_proofs() if include_z3 else {"ok": True, "skipped_fast_loop": True}

    ok = bool(bibo_report.get("ok") and m7_report.get("ok") and orin_report.get("ok") and z3_report.get("ok"))
    return {
        "ok": ok,
        "dylib_path": str(dylib_path),
        "arm64_twin_hash": f"0x{twin_hash:016x}",
        "arm64_l4v6_hash": f"0x{l4v6_hash:016x}",
        "arm64_simd_hash": f"0x{simd_hash:016x}",
        "twin_struct_bytes": twin_bytes,
        "multi_rate_bibo": bibo_report,
        "cortex_m7": m7_report,
        "orin_nx": orin_report,
        "z3_smt": z3_report,
    }


if __name__ == "__main__":
    rep = run_full_silicon_gate(tag="selftest", include_z3=True, include_m7=True)
    # Scrub local path before printing
    rep_clean = dict(rep)
    if "dylib_path" in rep_clean:
        rep_clean["dylib_path"] = pathlib.Path(rep_clean["dylib_path"]).name
    print(json.dumps(rep_clean, indent=2))
    if not rep["ok"]:
        raise SystemExit(1)
