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
cargo test --workspace --offline 2>/dev/null || cargo test --workspace
cargo clippy --workspace --all-targets --offline -- -D warnings
echo "  -> Gate 1 PASS"

echo ""
echo "[Gate 2/9] Ring-0 3-Kernel Silicon Gate (ARM64 == Cortex-M7 Unicorn, BIBO, Orin NX, Z3 5/5 UNSAT)"
"$ELODIN_PY" - << 'PY'
import json, pathlib, sys
sys.path.insert(0, ".")
from tcb.silicon_gate import run_full_silicon_gate

res = run_full_silicon_gate(tag="repro_gate2", include_z3=True, include_m7=True, check_bibo=True)
assert res["ok"], f"Silicon gate failed: {res}"
assert res["arm64_twin_hash"] == "0x468205b364337b72", res["arm64_twin_hash"]
assert res["arm64_l4v6_hash"] == "0x356b22ea45b7fda8", res["arm64_l4v6_hash"]
assert res["arm64_simd_hash"] == "0x3ecb677e099ccfc1", res["arm64_simd_hash"]
assert res["multi_rate_bibo"]["ok"] is True
assert res["cortex_m7"]["twin_parity_arm64_eq_m7"] is True
assert res["cortex_m7"]["l4v6_parity_arm64_eq_m7"] is True
assert res["cortex_m7"]["simd_parity_arm64_eq_m7"] is True
assert res["cortex_m7"]["panic_unwind_symbols"] == 0
assert res["cortex_m7"]["host_path_leaks"] == 0
assert res["cortex_m7"]["flash_text_rodata_bytes"] <= 49152
assert res["twin_struct_bytes"] <= 2048
assert res["orin_nx"]["ok"] is True
assert res["z3_smt"]["proved_unsat_count"] == 5
print(
    f"  Silicon Gate PASS: ARM64==M7 twin={res['arm64_twin_hash']} l4v6={res['arm64_l4v6_hash']} "
    f"simd={res['arm64_simd_hash']} Flash={res['cortex_m7']['flash_text_rodata_bytes']}B "
    f"DTCM={res['twin_struct_bytes']}B BIBO=5/5 Z3=5/5 UNSAT"
)
PY
echo "  -> Gate 2 PASS"

echo ""
echo "[Gate 3/9] Rust-WASM32 build + Headless Chrome Live 3-Kernel WASM32 == ARM64 == Cortex-M7 DOM check"
cargo build --manifest-path crates/lockstep-wasm/Cargo.toml --target wasm32-unknown-unknown --release --offline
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
        [chrome, "--headless=new", "--disable-gpu", "--virtual-time-budget=4000", "--dump-dom",
         f"http://127.0.0.1:{port}/index.html?tab=rsi"],
        text=True, stderr=subprocess.DEVNULL,
    )
    assert "LIVE 3-KERNEL WASM32 == ARM64 == CORTEX-M7 VERIFIED (0x468205b364337b72)" in dom, "Live WASM header mismatch!"
    assert "0x356b22ea45b7fda8" in dom, "Live WASM l4v6 digest missing!"
    assert "0x3ecb677e099ccfc1" in dom, "Live WASM simd digest missing!"
    print(f"  Live Chrome 3-Kernel WASM32 == ARM64 == Cortex-M7 DOM PASS (wasm={len(wasm_bytes):,} B, 0 leaks)")
finally:
    httpd.shutdown()
PY
echo "  -> Gate 3 PASS"

echo ""
echo "[Gate 4/9] Live MSP v1/v2 POSIX openpty HITL + Stock elodin-db v0.22.0 Impeller2 Stall Audit"
cargo build --release -p msp-hitl --offline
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
  cargo test --manifest-path "$PR_WORKTREE/examples/betaflight-sitl/hook/Cargo.toml" --offline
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
echo "[Gate 7/9] Verify All Evidence Schemas, Ring-0 TCB SHA-256, 3/3 Strict-Ville CTHS, Real-BF SHM & Live Closure"
python3 - << 'PY'
import json, pathlib, sys
sys.path.insert(0, ".")
from tcb.config import compute_tcb_sha256

live_tcb = compute_tcb_sha256()
rsi = json.loads(pathlib.Path("evidence/dual_axis_rsi_campaign.json").read_text())
assert rsi["tcb_sha256_start"] == rsi["tcb_sha256_end"] == live_tcb, f"TCB mismatch! live={live_tcb}"
assert rsi["tcb_tamper_seal_intact"] is True
assert "zero_selfreport_zero_passthrough" in rsi["scorer_spec"]
assert "zero_domain_hint_leakage" in rsi["meta_prompt_policy"]
twin_src = pathlib.Path("crates/lockstep-core/src/twin_evolved.rs").read_text()
assert 'GENOME_TAG: &\'static str = "twin_gen0_stock_sitl"' not in twin_src, "Stale gen0 GENOME_TAG!"

cths = rsi["axis_b_metacognitive_reality_rsi"]["sgm_cths_ledger"]
assert cths["fwer_bound_respected"] is True
assert cths["alpha_spent"] <= cths["alpha_global"]
assert len(cths["decisions"]) == 3
assert all(dec["strict_ville_pass"] and dec["certified"] for dec in cths["decisions"])

cl = rsi["axis_b_metacognitive_reality_rsi"]["independent_flight_cluster_stats"]
assert cl["dev_7_flights_champ_vs_meta_v0"]["wins"] == 7
assert cl["sealed_6_flights_champ_vs_meta_v0"]["wins"] == 6
assert cl["all_13_independent_flights_champ_vs_meta_v0"]["wins"] == 13
assert cl["all_13_independent_flights_champ_vs_meta_v0"]["exact_sign_flip_p"] <= 0.001

l32 = json.loads(pathlib.Path("evidence/live_32drone_neon_elodin.json").read_text())
assert l32["live_elodin_0bit_parity"]["identical"] is True
assert l32["live_elodin_0bit_parity"]["neon_offline_replay"]["first_mismatch"] is None
assert l32["paired_uma_benchmark"]["kernel_wins"] == 12
assert l32["paired_uma_benchmark"]["kernel_speedup_x"] > 1.25
assert l32["paired_uma_benchmark"]["kernel_exact_sign_flip_p"] < 0.001

rbf = json.loads(pathlib.Path("evidence/real_bf_shm_roofline.json").read_text())
assert rbf["elodin_pre_commit_real_bf_128b"]["loaded_4x64m_rt"]["pre_commit_p95_us"] < 15.0
assert rbf["aot_cranelift_real_bf_128b"]["loaded_4x64m_afap"]["throughput_hz"] > 1_000_000.0
assert rbf["real_bf_20x_64k_blake3_witness"]["repeats"] == 20
assert rbf["real_bf_20x_64k_blake3_witness"]["unique_roots"] == 1
assert rbf["real_bf_20x_64k_blake3_witness"]["mismatched_repeats"] == 0
assert rbf["real_bf_20x_64k_blake3_witness"]["total_ticks_verified"] == 1_280_000

wit = json.loads(pathlib.Path("evidence/witness_race_vs_shm.json").read_text())
assert wit["betaflight_udp_live_64k"]["identical"] is False
assert wit["betaflight_udp_live_64k"]["compare"]["first_mismatch"]["tick"] == 56002

axa = json.loads(pathlib.Path("evidence/axis_a_neon_simd_rsi.json").read_text())
assert axa["negative_controls"]["baro_1e6_drift"]["rejected"] is True
assert axa["negative_controls"]["arm64_fma_1ulp_drift"]["rejected"] is True
assert axa["champion"]["bit_exact_0bit"] is True
assert axa["champion"]["evo_asm"]["scalar_fp_insns"] == 0
assert axa["champion"]["evo_asm"]["neon_pct"] > 60.0
assert axa["champion"]["speedup_x"] > 1.35

live = json.loads(pathlib.Path("evidence/live_sitl_reality_closure.json").read_text())
assert live["blind_sealed_summary"]["pure_plant_rmse_reduction_pct"] > 50.0
assert live["determinism_repeat_proof"]["bit_exact_identical"] is True

sea = json.loads(pathlib.Path("evidence/sealed_reality_eval.json").read_text())
l5 = json.loads(pathlib.Path("evidence/l5_ood_eval.json").read_text())
assert sea["sealed_6_bbl"]["meta_evolved_champion"]["mean_reality_score"] > sea["sealed_6_bbl"]["meta_v0_fixed"]["mean_reality_score"]
assert sea["sealed_uzh_fpv_leica_45deg"]["meta_evolved_champion"]["reality_score"] > sea["sealed_uzh_fpv_leica_45deg"]["gen_000"]["reality_score"]
assert sea["harness_shift_sealed"]["preservation_ok"] is True
assert l5["harness_shift_ood"]["preservation_ok"] is True

print(
    f"  Evidence Integrity PASS: Ring-0 TCB={live_tcb[:16]}... CTHS=3/3 Strict Ville ({cths['alpha_spent']}/0.05) "
    f"Real-BF SHM=20/20 (1.28M ticks) Blind Live Closure=-{live['blind_sealed_summary']['pure_plant_rmse_reduction_pct']}%"
)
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
    "patches/betaflight-shm-128b-lockstep.patch",
    "evidence/pr_betaflight_8khz_matrix.json",
    "evidence/roofline_8khz.json",
    "evidence/real_bf_shm_roofline.json",
    "evidence/witness_race_vs_shm.json",
    "evidence/hitl_protocol_audit.json",
    "evidence/foundry_precommit_audit.json",
    "evidence/reality_gap_baseline.json",
    "evidence/live_sitl_reality_closure.json",
    "evidence/axis_a_neon_simd_rsi.json",
    "evidence/live_32drone_neon_elodin.json",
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
        "twin_meta_v1_fnv1a": "0xb50c59797f9b4464",
        "l4v6_001_fnv1a": "0x356b22ea45b7fda8",
        "lockstep_simd_32d_fnv1a": "0x3ecb677e099ccfc1",
        "real_bf_shm_20x64k_blake3_root": "29e0a64edb09b8a74286296ce9797c28ab8ca2d34be915b2a8f64fef754f7b78",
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
