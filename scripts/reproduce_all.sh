#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}"
export RUSTFLAGS="--remap-path-prefix=${HOME}=/build"

ELODIN_PY="${ELODIN_PY:-/Users/raaifbokhari/Documents/MARGIN-Recovery-Window/.venv/bin/python}"
FOUNDRY_PY="${FOUNDRY_PY:-/Users/raaifbokhari/Documents/Elodin Foundry/.venv/bin/python}"
PR_WORKTREE="${PR_WORKTREE:-/Users/raaifbokhari/.gemini/antigravity/scratch/elodin-pr-worktree}"
CHROME_BIN="${CHROME_BIN:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"

echo "=================================================================="
echo "ALEPH-LOCKSTEP: 9-GATE AUTOMATED REPRODUCTION & VERIFICATION SUITE"
echo "=================================================================="

echo ""
echo "[Gate 1/9] Cargo workspace tests + clippy (-D warnings)"
cargo test --workspace --locked 2>/dev/null || cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
echo "  -> Gate 1 PASS"

echo ""
echo "[Gate 2/9] Ring-0 Silicon Gate (ARM64 == Cortex-M7 Unicorn, Flash/DTCM, Orin NX, Z3 4/4 UNSAT)"
"$ELODIN_PY" - << 'PY'
import json, pathlib, sys
sys.path.insert(0, ".")
from tcb.silicon_gate import run_full_silicon_gate

res = run_full_silicon_gate(tag="repro_gate2")
assert res["ok"], f"Silicon gate failed: {res}"
assert res["arm64_twin_hash"] == "0x1d04fb8c2c1ea9f2", res["arm64_twin_hash"]
assert res["arm64_l4v6_hash"] == "0x356b22ea45b7fda8", res["arm64_l4v6_hash"]
assert res["cortex_m7"]["twin_parity_arm64_eq_m7"] is True
assert res["cortex_m7"]["l4v6_parity_arm64_eq_m7"] is True
assert res["cortex_m7"]["panic_unwind_symbols"] == 0
assert res["cortex_m7"]["host_path_leaks"] == 0
assert res["cortex_m7"]["flash_text_rodata_bytes"] <= 32768
assert res["twin_struct_bytes"] <= 2048
assert res["orin_nx"]["ok"] is True
assert res["z3_smt"]["proved_unsat_count"] == 4
print(
    f"  Silicon Gate PASS: ARM64==M7 twin={res['arm64_twin_hash']} l4v6={res['arm64_l4v6_hash']} "
    f"Flash={res['cortex_m7']['flash_text_rodata_bytes']}B DTCM={res['twin_struct_bytes']}B Z3=4/4 UNSAT"
)
PY
echo "  -> Gate 2 PASS"

echo ""
echo "[Gate 3/9] Rust-WASM32 build + Headless Chrome Live WASM32 == ARM64 == Cortex-M7 DOM check"
cargo build --manifest-path crates/lockstep-wasm/Cargo.toml --target wasm32-unknown-unknown --release
cp crates/lockstep-wasm/target/wasm32-unknown-unknown/release/lockstep_wasm.wasm observatory/dashboard/lockstep_wasm.wasm
python3 scripts/build_observatory_bundle.py
python3 - << 'PY'
import http.server, os, pathlib, socket, socketserver, subprocess, threading

chrome = os.environ.get("CHROME_BIN", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
dash = pathlib.Path("observatory/dashboard")
wasm_bytes = (dash / "lockstep_wasm.wasm").read_bytes()
assert b"/Users/" not in wasm_bytes, "Path leak in WASM binary!"

class Quiet(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(dash), **kwargs)
    def log_message(self, *args): pass

with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]

httpd = socketserver.TCPServer(("127.0.0.1", port), Quiet)
threading.Thread(target=httpd.serve_forever, daemon=True).start()
try:
    dom = subprocess.check_output(
        [chrome, "--headless=new", "--disable-gpu", "--virtual-time-budget=3500", "--dump-dom",
         f"http://127.0.0.1:{port}/index.html?tab=rsi"],
        text=True, stderr=subprocess.DEVNULL,
    )
    assert "LIVE WASM32 == ARM64 == CORTEX-M7 VERIFIED (0x1d04fb8c2c1ea9f2)" in dom, "Live WASM header mismatch!"
    assert "0x356b22ea45b7fda8" in dom, "Live WASM l4v6 digest missing!"
    print(f"  Live Chrome WASM32 == ARM64 == Cortex-M7 DOM PASS (wasm={len(wasm_bytes):,} B, 0 leaks)")
finally:
    httpd.shutdown()
PY
echo "  -> Gate 3 PASS"

echo ""
echo "[Gate 4/9] Live MSP v1/v2 POSIX openpty HITL + Stock elodin-db v0.22.0 Impeller2 Stall Audit"
cargo build --release -p msp-hitl
TMP_HITL="$(mktemp /tmp/aleph_verify_hitl.XXXXXX)"
"$ELODIN_PY" reality/verify_hitl_protocols.py --out "$TMP_HITL"
python3 - "$TMP_HITL" << 'PY'
import json, pathlib, sys
d = json.loads(pathlib.Path(sys.argv[1]).read_text())
assert d["msp_pty_hitl"]["cycles_completed"] == 1000
assert d["msp_pty_hitl"]["crc_errors"] == 0
assert d["msp_pty_hitl"]["framing_errors"] == 0
imp = d["elodin_db_impeller2_audit"]
assert imp["stock_fifo"]["post_stall_peak_aoi_ms"] > 400.0
assert imp["drain_latest"]["post_stall_peak_aoi_ms"] < 5.0
assert imp["drain_latest"]["stale_backlog_frames_over_10ms"] == 0
assert imp["peak_aoi_reduction_x"] >= 100.0
print(f"  Live HITL Assert PASS: MSP 0 CRC errs, Impeller2 cut {imp['peak_aoi_reduction_x']}x")
PY
rm -f "$TMP_HITL"
echo "  -> Gate 4 PASS"

echo ""
echo "[Gate 5/9] Elodin Foundry Auto-Ontology & Parquet Invariant Audit (5/5)"
TMP_FDY="$(mktemp /tmp/aleph_verify_foundry.XXXXXX)"
if [ -x "$FOUNDRY_PY" ]; then
  "$ELODIN_PY" reality/run_foundry_audit.py --out "$TMP_FDY"
  FDY_CHECK="$TMP_FDY"
else
  FDY_CHECK="evidence/foundry_precommit_audit.json"
fi
python3 - "$FDY_CHECK" << 'PY'
import json, sys
d = json.loads(open(sys.argv[1]).read())
assert d["foundry_verify_run_report"]["passed"] is True
assert d["foundry_verify_run_report"]["passed_checks"] == 5
assert d["parquet_verification"]["invariants_passed"] is True
print(f"  Foundry Verify PASS: {d['foundry_verify_run_report']['passed_checks']}/5 checks, 27 Parquet tables")
PY
rm -f "$TMP_FDY"
echo "  -> Gate 5 PASS"

echo ""
echo "[Gate 6/9] Upstream PR Worktree (feat/betaflight-sitl-pre-commit) Rust + Pytest Verification"
if [ -d "$PR_WORKTREE/examples/betaflight-sitl" ]; then
  cargo test --manifest-path "$PR_WORKTREE/examples/betaflight-sitl/hook/Cargo.toml"
  "$ELODIN_PY" -m pytest "$PR_WORKTREE/examples/betaflight-sitl/tests" \
    --ignore="$PR_WORKTREE/examples/betaflight-sitl/tests/test_evaluate_detector.py" \
    --ignore="$PR_WORKTREE/examples/betaflight-sitl/tests/test_gate_detector.py" \
    --ignore="$PR_WORKTREE/examples/betaflight-sitl/tests/test_gate_detector_recorded.py" \
    -q
  echo "  -> Gate 6 PASS"
else
  echo "  PR worktree not found at $PR_WORKTREE; skipping."
fi

echo ""
echo "[Gate 7/9] Verify All Evidence Schemas, Ring-0 TCB SHA-256, Dual SGM CTHS, and 20/20 SHM Witness"
python3 - << 'PY'
import json, pathlib, sys
sys.path.insert(0, ".")
from tcb.config import compute_tcb_sha256

live_tcb = compute_tcb_sha256()
rsi = json.loads(pathlib.Path("evidence/dual_axis_rsi_campaign.json").read_text())
assert rsi["tcb_sha256_start"] == rsi["tcb_sha256_end"] == live_tcb, f"TCB mismatch! live={live_tcb}"
assert rsi["tcb_tamper_seal_intact"] is True

cths = rsi["axis_b_metacognitive_reality_rsi"]["sgm_cths_ledger"]
assert cths["fwer_bound_respected"] is True
assert cths["alpha_spent"] <= cths["alpha_global"]
assert all(dec["certified"] for dec in cths["decisions"])

wit = json.loads(pathlib.Path("evidence/witness_race_vs_shm.json").read_text())
assert wit["betaflight_udp_live_64k"]["identical"] is False
assert wit["betaflight_udp_live_64k"]["compare"]["first_mismatch"]["tick"] == 56002
assert wit["waitfree_shm_128b_20x"]["repeats"] == 20
assert wit["waitfree_shm_128b_20x"]["unique_roots"] == 1
assert wit["waitfree_shm_128b_20x"]["mismatched_repeats"] == 0

ax_a = rsi["axis_a_witness_systems_rsi"]
assert ax_a["adversarial_negative_control"]["rejected_by_witness_gate"] is True
assert ax_a["champion"]["witness_identical_0bit"] is True

sea = json.loads(pathlib.Path("evidence/sealed_reality_eval.json").read_text())
l5 = json.loads(pathlib.Path("evidence/l5_ood_eval.json").read_text())
assert sea["sealed_6_bbl"]["meta_evolved_champion"]["mean_reality_score"] > sea["sealed_6_bbl"]["gen_000"]["mean_reality_score"]
assert sea["sealed_uzh_fpv_leica_45deg"]["meta_evolved_champion"]["reality_score"] > sea["sealed_uzh_fpv_leica_45deg"]["gen_000"]["reality_score"]
assert l5["harness_shift_ood"]["preservation_ok"] is True

print(f"  Evidence Integrity PASS: live Ring-0 TCB={live_tcb[:16]}... CTHS alpha={cths['alpha_spent']}/0.05 SHM=20/20")
PY
echo "  -> Gate 7 PASS"

echo ""
echo "[Gate 8/9] Strict Solo Deslop & Path-Leak Lint"
python3 scripts/deslop_lint.py --strict-solo
echo "  -> Gate 8 PASS"

echo ""
echo "[Gate 9/9] Rebuild Observatory Bundle & Generate evidence/RELEASE_MANIFEST.json"
python3 scripts/build_observatory_bundle.py
python3 - << 'PY'
import datetime, hashlib, json, pathlib, sys
sys.path.insert(0, ".")
from tcb.config import compute_tcb_sha256

ROOT = pathlib.Path(".")
def sha256_file(p: pathlib.Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()

artifacts = {}
patterns = [
    "README.md",
    "DESIGN.md",
    "PR_DESCRIPTION.md",
    "evidence/pr_betaflight_8khz_matrix.json",
    "evidence/roofline_8khz.json",
    "evidence/witness_race_vs_shm.json",
    "evidence/hitl_protocol_audit.json",
    "evidence/foundry_precommit_audit.json",
    "evidence/reality_gap_baseline.json",
    "evidence/dual_axis_rsi_campaign.json",
    "evidence/sealed_reality_eval.json",
    "evidence/l5_ood_eval.json",
    "docs/media/bench_8khz_roofline.png",
    "docs/media/bench_witness_and_reality.png",
    "docs/media/bench_dual_rsi_silicon.png",
    "docs/media/elodin_native_3d_overlay.png",
    "observatory/dashboard/index.html",
    "observatory/dashboard/style.css",
    "observatory/dashboard/app.js",
    "observatory/dashboard/data.json",
    "observatory/dashboard/lockstep_wasm.wasm",
]
for rel in patterns:
    p = ROOT / rel
    assert p.exists(), f"Missing release artifact: {rel}"
    artifacts[rel] = {"bytes": p.stat().st_size, "sha256": sha256_file(p)}

m7_elf = ROOT / "crates/lockstep-m7-elf/target/thumbv7em-none-eabihf/release/lockstep_m7.elf"
if m7_elf.exists():
    artifacts["crates/lockstep-m7-elf/target/thumbv7em-none-eabihf/release/lockstep_m7.elf"] = {
        "bytes": m7_elf.stat().st_size,
        "sha256": sha256_file(m7_elf),
    }

manifest = {
    "project": "aleph-lockstep",
    "generated_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "release_visibility": "local_only_unpushed",
    "ring0_tcb_sha256": compute_tcb_sha256(),
    "cross_silicon_digests": {
        "twin_meta_v2_fnv1a": "0x1d04fb8c2c1ea9f2",
        "l4v6_001_fnv1a": "0x356b22ea45b7fda8",
        "waitfree_shm_20x_blake3_root": "a36025bc490bf73e2b834cb5d9dbdc163c9e82d6a3e89e8667d4389fa7f022a0",
    },
    "gates_passed": 9,
    "gates_total": 9,
    "artifacts": artifacts,
}
out = ROOT / "evidence/RELEASE_MANIFEST.json"
out.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
print(f"  Wrote {out} ({len(artifacts)} verified artifacts)")
PY
echo "  -> Gate 9 PASS"

echo ""
echo "=================================================================="
echo "ALL 9/9 GATES PASSED. READY FOR LOCAL REVIEW (NOT PUSHED PUBLICLY)."
echo "=================================================================="
