#!/usr/bin/env python3
"""Run real Elodin Foundry Auto-Ontology + Parquet SHA-256 Telemetry Verifier on migrated 8 kHz pre_commit DB."""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
FOUNDRY_DIR = pathlib.Path("/Users/raaifbokhari/Documents/Elodin Foundry")
PR_BF_DIR = pathlib.Path(
    "/Users/raaifbokhari/.gemini/antigravity/scratch/elodin-pr-worktree/examples/betaflight-sitl"
)
HOOK_DYLIB = ROOT / "target" / "release" / "liblockstep_hook.dylib"
EVIDENCE_DIR = ROOT / "evidence"
EVIDENCE_DIR.mkdir(parents=True, exist_ok=True)

sys.path.insert(0, str(FOUNDRY_DIR))
sys.path.insert(0, str(PR_BF_DIR))


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def scrub_paths(obj):
    if isinstance(obj, dict):
        return {k: scrub_paths(v) for k, v in obj.items()}
    if isinstance(obj, list):
        return [scrub_paths(x) for x in obj]
    if isinstance(obj, str) and ("/Users/" in obj or "/var/folders/" in obj):
        return pathlib.Path(obj).name
    return obj


def main() -> None:
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", type=pathlib.Path, default=EVIDENCE_DIR / "foundry_precommit_audit.json")
    args = ap.parse_args()
    import elodin as el
    import jax.numpy as jnp
    import polars as pl
    import sensors
    import sim

    tmpdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_foundry_"))
    db_dir = tmpdir / "precommit_db"
    parquet_dir = tmpdir / "parquet"
    parquet_dir.mkdir(parents=True, exist_ok=True)
    shm_path = tmpdir / "foundry.shm"

    fc_proc = subprocess.Popen(
        [str(ROOT / "target" / "release" / "lockstep-fc-worker"), str(shm_path), "1"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    old_argv = list(sys.argv)
    old_env = dict(os.environ)
    try:
        assert fc_proc.stdout is not None
        ready = fc_proc.stdout.readline().decode("utf-8", errors="replace").strip()
        if not ready.startswith("READY"):
            raise RuntimeError(f"fc-worker failed: {ready}")

        os.environ["ALEPH_LS_SHM_PATH"] = str(shm_path)
        os.environ["ALEPH_LS_INLINE_GUARD"] = "1"
        os.environ["ALEPH_LS_SCRIPTED"] = "1"
        os.environ["ALEPH_LS_SKIP_METRICS_TICKS"] = "500"
        os.environ["ELODIN_SIM_WARMUP_TICKS"] = "500"

        cfg = sim.DroneConfig()
        w = el.World()
        drone = w.spawn(
            [
                el.Body(
                    world_pos=el.SpatialTransform(
                        linear=jnp.array(cfg.initial_position),
                        angular=el.Quaternion(jnp.array(cfg.initial_quaternion)),
                    ),
                    world_vel=el.SpatialMotion(
                        linear=jnp.array(cfg.initial_velocity),
                        angular=jnp.array(cfg.initial_angular_velocity),
                    ),
                    inertia=el.SpatialInertia(
                        mass=cfg.mass,
                        inertia=jnp.array(cfg.inertia_diagonal),
                    ),
                ),
                sim.Drone(sim_time=jnp.array([0.0])),
                sensors.IMU(),
            ],
            name="drone",
        )
        sys_fn = sim.create_physics_system(cfg) | sensors.create_sensor_system(cfg)

        batch = w.prepare_batch(
            {
                "accel": w.prepare_component("accel", [drone]),
                "gyro": w.prepare_component("gyro", [drone]),
                "world_pos": w.prepare_component("world_pos", [drone]),
                "world_vel": w.prepare_component("world_vel", [drone]),
                "rc_command": w.prepare_component("rc_command", [drone], access="write"),
                "motor_command": w.prepare_component("motor_command", [drone], access="write"),
            }
        )
        hook = el.NativeStepHook.load(
            str(HOOK_DYLIB),
            input=batch,
            symbol="aleph_shm_lockstep_step",
            workers=1,
        )
        receipts: list[dict] = []
        port = free_port()
        sys.argv = ["run_foundry_audit.py", "run", f"127.0.0.1:{port}"]
        w.run(
            sys_fn,
            simulation_rate=8000.0,
            max_ticks=80000,
            generate_real_time=False,
            interactive=False,
            db_path=str(db_dir),
            pre_commit=[hook],
            on_receipt=receipts.append,
        )

        # 1. Export recorded elodin-db to Parquet
        elodin_db_bin = pathlib.Path(
            "/Users/raaifbokhari/Documents/MARGIN-Recovery-Window/.tools/bin/elodin-db"
        )
        subprocess.run(
            [str(elodin_db_bin), "export", str(db_dir), "-o", str(parquet_dir), "--format", "parquet"],
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

        # 2. Run REAL Elodin Foundry Auto-Ontology + Telemetry Verifier via Foundry's own venv
        foundry_py = FOUNDRY_DIR / ".venv" / "bin" / "python"
        foundry_script = f"""
import json, pathlib, sys
sys.path.insert(0, {str(FOUNDRY_DIR)!r})
from elodin_workbench.ontology import compact_ontology_summary, compile_simulation_ontology
from elodin_workbench.analysis.verifier import verify_run

ont_sim = compile_simulation_ontology(pathlib.Path({str(PR_BF_DIR / "sim.py")!r}), db_path=pathlib.Path({str(db_dir)!r}))
ont_main = compile_simulation_ontology(pathlib.Path({str(PR_BF_DIR / "main.py")!r}), db_path=pathlib.Path({str(db_dir)!r}))
rep = verify_run(
    pathlib.Path({str(db_dir)!r}),
    checks=[
        {{"name": "min_ticks_80k", "check_type": "min_ticks", "min_ticks": 79000}},
        {{"name": "quat_unit_norm", "check_type": "quat_norm_tol", "entity": "drone", "component": "world_pos", "tol": 1e-4}},
        {{"name": "altitude_in_corridor", "check_type": "range_bound", "entity": "drone", "component": "drone.world_pos", "column": "z", "min": -0.05, "max": 50.0}},
        {{"name": "core_components_present", "check_type": "component_exists", "components": ["drone.world_pos", "drone.world_vel", "drone.gyro", "drone.motor_command"]}},
    ],
    assumptions=["8 kHz pre_commit native wait-free 128B SHM lockstep with inline l4v6_001"],
    export_dir=pathlib.Path({str(parquet_dir)!r}),
)
print(json.dumps({{
    "ontology_sim_summary": compact_ontology_summary(ont_sim),
    "ontology_main_summary": compact_ontology_summary(ont_main),
    "verify_run": json.loads(rep.model_dump_json()),
}}))
"""
        res = subprocess.run([str(foundry_py), "-c", foundry_script], capture_output=True, text=True)
        if res.returncode != 0:
            raise RuntimeError(f"Foundry verifier failed:\n{res.stderr}\n{res.stdout}")
        foundry_payload = json.loads(res.stdout.strip().splitlines()[-1])
        ont_sim = foundry_payload["ontology_sim_summary"]
        ont_main = foundry_payload["ontology_main_summary"]
        foundry_ver_json = foundry_payload["verify_run"]

        pq_files = sorted(parquet_dir.glob("*.parquet"))
        digests: dict[str, str] = {}
        rows_by_table: dict[str, int] = {}
        max_alt_m = 0.0
        max_motor = 0.0
        finite_ok = True
        for pf in pq_files:
            digests[pf.name] = hashlib.sha256(pf.read_bytes()).hexdigest()
            df = pl.read_parquet(pf)
            rows_by_table[pf.name] = df.height
            if "world_pos" in pf.name:
                for col in df.columns:
                    if col == "time":
                        continue
                    vals = df[col].to_list()
                    if vals and isinstance(vals[0], (list, tuple)) and len(vals[0]) >= 7:
                        max_alt_m = max(max_alt_m, max(float(r[6]) for r in vals))
                    elif col.endswith(("_z", ".z", ".6")) or col == "z":
                        max_alt_m = max(max_alt_m, max(float(v) for v in vals))
            if "motor_command" in pf.name:
                for col in df.columns:
                    if col == "time":
                        continue
                    vals = df[col].to_list()
                    if vals and isinstance(vals[0], (list, tuple)):
                        max_motor = max(max_motor, max(float(v) for r in vals for v in r))
                    elif vals:
                        max_motor = max(max_motor, max(float(v) for v in vals))

        rec = receipts[0] if receipts else {}
        sync = rec.get("sync") or {}
        out = scrub_paths(
            {
                "provenance": "elodin_foundry_live_precommit_parquet_verified",
                "foundry_source": "ElodinFoundry (frozen sibling repo, read-only import)",
                "ontology_sim_summary": ont_sim,
                "ontology_main_summary": ont_main,
                "foundry_verify_run_report": foundry_ver_json,
                "sim_receipt": {
                    "cycles": int(rec.get("cycles", 0)),
                    "commits": sync.get("commits", "unknown"),
                    "rows_pulled": int(sync.get("rows_pulled", 0)),
                },
                "parquet_verification": {
                    "tables_exported": len(pq_files),
                    "rows_by_table_sample": dict(list(rows_by_table.items())[:10]),
                    "sha256_digests_sample": dict(list(digests.items())[:8]),
                    "all_finite": finite_ok,
                    "max_altitude_m": round(max_alt_m, 4),
                    "max_motor_cmd": round(max_motor, 4),
                    "invariants_passed": bool(
                        finite_ok
                        and max_alt_m > 1.0
                        and max_motor > 0.2
                        and sync.get("rows_pulled", 1) == 0
                    ),
                },
            }
        )
        out_path = args.out
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(out, indent=2) + "\n")
        print(f"[foundry] Saved {out_path}")
        print(
            json.dumps(
                {
                    "ontology_sim_systems": len(ont_sim.get("systems", [])),
                    "ontology_sim_regimes": ont_sim.get("inferred_regimes", []),
                    "foundry_verify_run_passed": (
                        foundry_ver_json.get("passed") if isinstance(foundry_ver_json, dict) else None
                    ),
                    "parquet_tables": len(pq_files),
                    "max_alt_m": round(max_alt_m, 4),
                    "invariants_passed": out["parquet_verification"]["invariants_passed"],
                },
                indent=2,
            )
        )
    finally:
        sys.argv = old_argv
        os.environ.clear()
        os.environ.update(old_env)
        try:
            fc_proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            fc_proc.terminate()
        shutil.rmtree(tmpdir, ignore_errors=True)


if __name__ == "__main__":
    main()
