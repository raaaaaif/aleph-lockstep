"""Real ARM64 Machine-Code Disassembly Forensics (`otool -tV`) for Axis-A Systems RSI.

Disassembles exact exported ARM64 kernel symbols from `liblockstep_hook.dylib` and extracts:
- total instructions
- 128-bit NEON SIMD vector instructions (.2d / .4s / .8h / .16b / q-reg ld/st / fcvtl)
- scalar FP arithmetic instructions (fmul/fadd/fsub/fneg/fmadd on d/s regs)
- branch & compare instructions (b, b.*, cbz, cbnz, cmp)
- memory load/store instructions (ldr, str, ldp, stp, ld1, st1)
- stack frame size (bytes)
- compact annotated assembly snippet for KernelSeek LLM prompt grounding
"""

from __future__ import annotations

import pathlib
import re
import subprocess
from typing import Any

NEON_RE = re.compile(
    r"(\.(2d|4s|2s|8h|4h|16b|8b|d|s)\b|\bq[0-9]+\b|\bfcvtl\b|\bld1\b|\bst1\b|\bzip[12]\b|\buzp[12]\b|\btrn[12]\b)"
)
SCALAR_FP_RE = re.compile(
    r"^\s*(fmul|fadd|fsub|fneg|fdiv|fmadd|fmsub|fnmadd|fnmsub|fcvt)\s+[ds][0-9]+"
)
BRANCH_RE = re.compile(r"^\s*(b|b\.[a-z]+|bl|cbz|cbnz|tbz|tbnz|cmp|cmn|fcmp)\b")
MEM_RE = re.compile(r"^\s*(ldr|ldrb|ldrh|ldp|ld1|ldur|str|strb|strh|stp|st1|stur)\b")
STACK_SUB_RE = re.compile(r"sub\s+sp,\s+sp,\s+#(0x[0-9a-fA-F]+|[0-9]+)")


def disassemble_symbol(dylib_path: pathlib.Path, symbol_name: str) -> dict[str, Any]:
    """Disassemble a single Mach-O ARM64 symbol with `otool -tV` and compute microarch metrics."""
    raw = subprocess.check_output(
        ["/usr/bin/otool", "-tV", str(dylib_path)],
        text=True,
        stderr=subprocess.DEVNULL,
    )
    target_hdr = f"_{symbol_name}:"
    insns: list[str] = []
    inside = False
    for line in raw.splitlines():
        s = line.strip()
        if s.endswith(":") and not s[0].isdigit():
            if s == target_hdr or s == f"{symbol_name}:":
                inside = True
                continue
            # Allow consecutive aliased Mach-O labels (LLVM ICF) before first instruction
            if inside and len(insns) > 0:
                break
            continue
        if inside and s:
            # otool format: "0000000000012340\tadd\tx0, x0, #0x1"
            parts = line.split("\t", 1)
            if len(parts) == 2:
                insns.append(parts[1].strip())

    neon_count = 0
    neon_alu_count = 0
    neon_mem_count = 0
    scalar_fp_count = 0
    branch_count = 0
    mem_count = 0
    stack_bytes = 0

    for ins in insns:
        low = ins.lower()
        is_neon = bool(NEON_RE.search(low))
        is_mem = bool(MEM_RE.match(low))
        if is_neon:
            neon_count += 1
            if is_mem:
                neon_mem_count += 1
            else:
                neon_alu_count += 1
        if SCALAR_FP_RE.match(low):
            scalar_fp_count += 1
        if BRANCH_RE.match(low):
            branch_count += 1
        if is_mem:
            mem_count += 1
        m_stk = STACK_SUB_RE.search(low)
        if m_stk:
            val = int(m_stk.group(1), 0)
            stack_bytes = max(stack_bytes, val)

    total = len(insns)
    neon_pct = round(100.0 * neon_count / max(total, 1), 1)
    sample_lines = insns[:28] + (["..."] + insns[-10:] if len(insns) > 38 else [])
    return {
        "symbol": symbol_name,
        "total_insns": total,
        "neon_simd_insns": neon_count,
        "neon_alu_insns": neon_alu_count,
        "neon_mem_insns": neon_mem_count,
        "neon_pct": neon_pct,
        "scalar_fp_insns": scalar_fp_count,
        "branch_insns": branch_count,
        "mem_insns": mem_count,
        "stack_frame_bytes": stack_bytes,
        "asm_excerpt": "\n".join(sample_lines),
    }
