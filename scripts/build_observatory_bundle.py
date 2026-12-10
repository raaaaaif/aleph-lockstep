#!/usr/bin/env python3
"""Compile the local 4-tab Rust-WASM Observatory bundle from verified evidence JSONs + wasm32 binary."""

from __future__ import annotations

import json
import pathlib
import shutil
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parent.parent
EVIDENCE = ROOT / "evidence"
MEDIA = ROOT / "docs/media"
DASH = ROOT / "observatory/dashboard"
WASM_SRC = ROOT / "crates/lockstep-wasm/target/wasm32-unknown-unknown/release/lockstep_wasm.wasm"


def scrub(obj: Any) -> Any:
    if isinstance(obj, dict):
        return {k: scrub(v) for k, v in obj.items()}
    if isinstance(obj, list):
        return [scrub(x) for x in obj]
    if isinstance(obj, str) and ("/Users/" in obj or "/var/folders/" in obj):
        return pathlib.Path(obj).name
    return obj


def main() -> None:
    DASH.mkdir(parents=True, exist_ok=True)
    (DASH / "media").mkdir(parents=True, exist_ok=True)

    assert WASM_SRC.is_file(), f"Missing WASM binary: {WASM_SRC}"
    shutil.copy2(WASM_SRC, DASH / "lockstep_wasm.wasm")

    for png in MEDIA.glob("*.png"):
        shutil.copy2(png, DASH / "media" / png.name)

    files = {
        "roofline": "roofline_8khz.json",
        "real_bf": "real_bf_shm_roofline.json",
        "witness": "witness_race_vs_shm.json",
        "hitl": "hitl_protocol_audit.json",
        "reality": "reality_gap_baseline.json",
        "live_closure": "live_sitl_reality_closure.json",
        "foundry": "foundry_precommit_audit.json",
        "axis_a_simd": "axis_a_neon_simd_rsi.json",
        "live_32drone": "live_32drone_neon_elodin.json",
        "rsi": "dual_axis_rsi_campaign.json",
        "sealed": "sealed_reality_eval.json",
        "l5": "l5_ood_eval.json",
    }
    bundle: dict[str, Any] = {}
    for key, fname in files.items():
        p = EVIDENCE / fname
        bundle[key] = scrub(json.loads(p.read_text(encoding="utf-8")))

    out_json = DASH / "data.json"
    out_json.write_text(json.dumps(bundle, indent=2) + "\n", encoding="utf-8")
    raw_txt = out_json.read_text(encoding="utf-8")
    assert "/Users/" not in raw_txt, "Host path leak detected in observatory data.json!"
    print(
        f"[observatory] Built {out_json} ({len(raw_txt):,} B), "
        f"lockstep_wasm.wasm ({(DASH / 'lockstep_wasm.wasm').stat().st_size:,} B), "
        f"{len(list((DASH / 'media').glob('*.png')))} media PNGs."
    )


if __name__ == "__main__":
    main()
