#!/usr/bin/env python3
"""Live 32-Drone Elodin `pre_commit` Benchmark & 0-Bit BLAKE3 Proof:
Reference Scalar (`aleph_batch32_ref_step`) vs. Axis-A Evolved ARM64 NEON SIMD
(`aleph_batch32_neon_step`) inside a real 32-drone Elodin 6-DoF physics world
under 4x64 MiB UMA memory-bandwidth contention.
"""

from __future__ import annotations

import itertools
import json
import multiprocessing
import os
import pathlib
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parent.parent
PR_BF_DIR = pathlib.Path(
    "/Users/raaifbokhari/.gemini/antigravity/scratch/elodin-pr-worktree/examples/betaflight-sitl"
)
HOOK_DYLIB = ROOT / "target/release/liblockstep_hook.dylib"
N_DRONES = 32

sys.path.insert(0, str(PR_BF_DIR))


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _uma_worker(stop_evt: Any) -> None:
    buf = bytearray(64 * 1024 * 1024)
    idx = 0
    mask = len(buf) - 1
    while not stop_evt.is_set():
        for _ in range(2048):
            buf[idx] = (buf[idx] + 1) & 0xFF
            idx = (idx + 128) & mask


def start_uma_aggressors(n: int) -> tuple[Any, list[multiprocessing.Process]]:
    if n <= 0:
        return None, []
    stop_evt = multiprocessing.Event()
    procs = [multiprocessing.Process(target=_uma_worker, args=(stop_evt,), daemon=True) for _ in range(n)]
    for p in procs:
        p.start()
    time.sleep(0.15)
    return stop_evt, procs


def stop_uma_aggressors(stop_evt: Any, procs: list[multiprocessing.Process]) -> None:
    if stop_evt is not None:
        stop_evt.set()
    for p in procs:
        p.join(timeout=2.0)
        if p.is_alive():
            p.terminate()


def exact_paired_sign_flip_p(deltas: list[float]) -> float:
    """Exact one-sided paired sign-flip permutation p-value for mean(deltas) > 0."""
    n = len(deltas)
    obs = sum(deltas) / n
    ge = 0
    total = 1 << n
    for bits in itertools.product((-1.0, 1.0), repeat=n):
        m = sum(b * d for b, d in zip(bits, deltas)) / n
        if m >= obs - 1e-12:
            ge += 1
    return ge / total


def run_live_32drone_elodin(
    *,
    symbol: str,
    ticks: int = 8000,
    warmup_skip_ticks: int = 500,
    witness_path: pathlib.Path | None = None,
    witness_raw: bool = False,
) -> dict[str, Any]:
    import elodin as el
    import jax.numpy as jnp
    import sensors
    import sim

    tmpdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_live32_"))
    stats_path = tmpdir / "batch32_stats.json"
    db_path = tmpdir / "db"
    old_argv = list(sys.argv)
    old_env = dict(os.environ)
    try:
        os.environ["ALEPH_LS_SKIP_METRICS_TICKS"] = str(warmup_skip_ticks)
        os.environ["ELODIN_SIM_WARMUP_TICKS"] = str(warmup_skip_ticks)
        os.environ["ALEPH_LS_STATS_JSON"] = str(stats_path)

        cfg = sim.DroneConfig()
        w = el.World()
        drones = []
        for idx in range(N_DRONES):
            row = idx // 8
            col = idx % 8
            pos = [float(col) * 2.5, float(row) * 2.5, float(cfg.initial_position[2]) + 0.05 * idx]
            vel = [0.2 * ((idx % 5) - 2), -0.15 * ((idx % 3) - 1), 0.1 * (idx % 4)]
            d = w.spawn(
                [
                    el.Body(
                        world_pos=el.SpatialTransform(
                            linear=jnp.array(pos),
                            angular=el.Quaternion(jnp.array(cfg.initial_quaternion)),
                        ),
                        world_vel=el.SpatialMotion(
                            linear=jnp.array(vel),
                            angular=el.Quaternion(jnp.array([0.0, 0.0, 0.0, 1.0])).vector()[:3]
                            if False
                            else jnp.array([0.05 * ((idx % 3) - 1), -0.04, 0.03]),
                        ),
                        inertia=el.SpatialInertia(
                            mass=cfg.mass,
                            inertia=jnp.array(cfg.inertia_diagonal),
                        ),
                    ),
                    sim.Drone(sim_time=jnp.array([0.0])),
                    sensors.IMU(),
                ],
                name=f"drone_{idx:02d}",
            )
            drones.append(d)

        sys_fn = sim.create_physics_system(cfg) | sensors.create_sensor_system(cfg)
        batch = w.prepare_batch(
            {
                "accel": w.prepare_component("accel", drones),
                "gyro": w.prepare_component("gyro", drones),
                "world_pos": w.prepare_component("world_pos", drones),
                "world_vel": w.prepare_component("world_vel", drones),
                "rc_command": w.prepare_component("rc_command", drones, access="write"),
                "motor_command": w.prepare_component("motor_command", drones, access="write"),
            }
        )
        wtrace = None
        if witness_path is not None:
            wplan = w.prepare_witness(
                {"exchange": batch},
                channels={
                    "betaflight.fdm": (batch, 144),
                    "betaflight.rc": (batch, 40),
                    "betaflight.motors": (batch, 32),
                },
                external={"betaflight.servo_reply": (batch, 16)},
                stages=["after_systems", "after_hook:0", "after_commit"],
            )
            wtrace = el.DeterminismTrace(str(witness_path), wplan, raw=witness_raw)

        hook = el.NativeStepHook.load(
            str(HOOK_DYLIB),
            input=batch,
            symbol=symbol,
            workers=1,
        )
        receipts: list[dict[str, Any]] = []
        port = free_port()
        sys.argv = ["bench_live_32drone_neon.py", "run", f"127.0.0.1:{port}"]
        kw: dict[str, Any] = dict(
            simulation_rate=8000.0,
            max_ticks=ticks,
            generate_real_time=False,
            interactive=False,
            db_path=str(db_path),
            pre_commit=[hook],
            on_receipt=receipts.append,
        )
        if wtrace is not None:
            kw["determinism_trace"] = wtrace
        w.run(sys_fn, **kw)

        rec = receipts[0]
        wall_ns = max(float(rec.get("wall_ns", 1.0)), 1.0)
        cycles = int(rec.get("cycles", 0))
        hz = cycles * 1e9 / wall_ns
        pc = rec.get("pre_commit") or {}
        pc_cnt = max(int(pc.get("count", 1)), 1)
        pc_mean_us = float(pc.get("sum_ns", 0)) / pc_cnt / 1e3
        sync = rec.get("sync") or {}
        phase = json.loads(stats_path.read_text()) if stats_path.exists() else {}

        return {
            "symbol": symbol,
            "n_drones": N_DRONES,
            "ticks": ticks,
            "steady_cycles": cycles,
            "throughput_hz": round(hz, 1),
            "aggregate_drone_hz": round(hz * N_DRONES, 1),
            "rt_factor_aggregate": round((hz * N_DRONES) / 8000.0, 2),
            "pre_commit_mean_us": round(pc_mean_us, 3),
            "pre_commit_p50_us": round(float(pc.get("p50_ns", 0)) / 1e3, 3),
            "pre_commit_p95_us": round(float(pc.get("p95_ns", 0)) / 1e3, 3),
            "pre_commit_p99_us": round(float(pc.get("p99_ns", 0)) / 1e3, 3),
            "rows_pulled": int(sync.get("rows_pulled", 0)),
            "phase_stats": phase,
        }
    finally:
        sys.argv = old_argv
        os.environ.clear()
        os.environ.update(old_env)
        shutil.rmtree(tmpdir, ignore_errors=True)


def run_trial_isolated(*, symbol: str, ticks: int = 8000, warmup_skip_ticks: int = 500) -> dict[str, Any]:
    """Run one 32-drone Elodin trial in an isolated subprocess to prevent cumulative sparse mmap growth."""
    out_file = pathlib.Path(tempfile.mktemp(suffix=".json"))
    try:
        env = dict(os.environ)
        env["RUST_LOG"] = "error"
        subprocess.run(
            [
                sys.executable,
                str(pathlib.Path(__file__).resolve()),
                "--single-trial",
                symbol,
                str(ticks),
                str(warmup_skip_ticks),
                str(out_file),
            ],
            check=True,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return json.loads(out_file.read_text(encoding="utf-8"))
    finally:
        out_file.unlink(missing_ok=True)


def main() -> None:
    import elodin as el

    print("=== [1/2] Live 32-Drone Elodin DeterminismTrace 0-Bit Parity Proof (Scalar Ref vs. Evolved NEON) ===")
    wdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_live32_wit_"))
    try:
        ref_wit = wdir / "batch32_ref_raw.wit"
        neon_wit = wdir / "batch32_neon_raw.wit"
        r_ref = run_live_32drone_elodin(
            symbol="aleph_batch32_ref_step",
            ticks=4000,
            warmup_skip_ticks=200,
            witness_path=ref_wit,
            witness_raw=True,
        )
        r_neon = run_live_32drone_elodin(
            symbol="aleph_batch32_neon_step",
            ticks=4000,
            warmup_skip_ticks=200,
            witness_path=neon_wit,
            witness_raw=True,
        )
        ref_root = el.determinism.inspect(str(ref_wit))["trailer"]["root"]
        neon_root = el.determinism.inspect(str(neon_wit))["trailer"]["root"]
        cmp = el.determinism.compare(str(ref_wit), str(neon_wit))

        # Offline replay of the 32-drone live NEON raw witness through the evolved ARM64 NEON hook
        t0 = time.monotonic()
        rep = el.determinism.replay_hook(
            str(neon_wit),
            str(HOOK_DYLIB),
            symbol="aleph_batch32_neon_step",
        )
        rep_wall = time.monotonic() - t0
        rep_drone_hz = (rep["ticks"] * N_DRONES) / max(rep_wall, 1e-6)

        assert cmp["identical"], f"Live 32-drone Elodin witness mismatch: {cmp}"
        assert ref_root == neon_root, f"Root mismatch: {ref_root} != {neon_root}"
        assert rep.get("first_mismatch") is None, f"Offline replay mismatch: {rep}"

        parity = {
            "n_drones": N_DRONES,
            "ticks_verified": 4000,
            "total_live_drone_ticks": 4000 * N_DRONES,
            "ref_blake3_root": ref_root,
            "neon_blake3_root": neon_root,
            "identical": bool(cmp["identical"]),
            "ref_max_alt_m": round(float(r_ref["phase_stats"]["max_alt"]), 6),
            "neon_max_alt_m": round(float(r_neon["phase_stats"]["max_alt"]), 6),
            "neon_offline_replay": {
                "symbol": "aleph_batch32_neon_step",
                "ticks": int(rep["ticks"]),
                "bytes_verified": int(rep["bytes"]),
                "first_mismatch": rep.get("first_mismatch"),
                "wall_s": round(rep_wall, 4),
                "aggregate_drone_hz": round(rep_drone_hz, 1),
            },
        }
        print(
            f"  0-bit LIVE 32-drone Elodin parity PASS: root={ref_root}, "
            f"max_alt={parity['ref_max_alt_m']:.4f} m, "
            f"NEON offline replay {rep['ticks']} ticks ({rep['bytes']:,} B, mismatch=None, {rep_drone_hz:,.0f} drone-Hz)"
        )
    finally:
        shutil.rmtree(wdir, ignore_errors=True)

    print("\n=== [2/2] Paired Interleaved Live 32-Drone Elodin Benchmark under 4x64 MiB UMA Contention ===")
    n_pairs = 12
    ticks_per_trial = 8000
    stop_evt, agg = start_uma_aggressors(4)
    trials: list[dict[str, Any]] = []
    try:
        for k in range(n_pairs):
            if k % 2 == 0:
                ref = run_trial_isolated(symbol="aleph_batch32_ref_step", ticks=ticks_per_trial)
                neon = run_trial_isolated(symbol="aleph_batch32_neon_step", ticks=ticks_per_trial)
            else:
                neon = run_trial_isolated(symbol="aleph_batch32_neon_step", ticks=ticks_per_trial)
                ref = run_trial_isolated(symbol="aleph_batch32_ref_step", ticks=ticks_per_trial)

            rk = float(ref["phase_stats"]["kernel"]["mean_ns"])
            nk = float(neon["phase_stats"]["kernel"]["mean_ns"])
            rk_p50 = float(ref["phase_stats"]["kernel"]["p50_ns"])
            nk_p50 = float(neon["phase_stats"]["kernel"]["p50_ns"])
            rh = float(ref["phase_stats"]["total_hook"]["mean_ns"])
            nh = float(neon["phase_stats"]["total_hook"]["mean_ns"])
            trials.append(
                {
                    "pair": k + 1,
                    "order": "ref_first" if k % 2 == 0 else "neon_first",
                    "ref_kernel_mean_ns": rk,
                    "neon_kernel_mean_ns": nk,
                    "kernel_speedup_x": round(rk / max(nk, 1.0), 4),
                    "ref_kernel_p50_ns": rk_p50,
                    "neon_kernel_p50_ns": nk_p50,
                    "ref_hook_mean_ns": rh,
                    "neon_hook_mean_ns": nh,
                    "hook_speedup_x": round(rh / max(nh, 1.0), 4),
                    "ref_pre_commit_p50_us": ref["pre_commit_p50_us"],
                    "neon_pre_commit_p50_us": neon["pre_commit_p50_us"],
                    "ref_pre_commit_p95_us": ref["pre_commit_p95_us"],
                    "neon_pre_commit_p95_us": neon["pre_commit_p95_us"],
                    "ref_agg_drone_hz": ref["aggregate_drone_hz"],
                    "neon_agg_drone_hz": neon["aggregate_drone_hz"],
                }
            )
            print(
                f"  Pair {k+1:2d}: kernel {rk:6.1f} -> {nk:6.1f} ns ({rk/max(nk,1.0):.3f}x) | "
                f"hook {rh:6.1f} -> {nh:6.1f} ns ({rh/max(nh,1.0):.3f}x) | "
                f"agg {ref['aggregate_drone_hz']:,.0f} -> {neon['aggregate_drone_hz']:,.0f} drone-Hz"
            )
    finally:
        stop_uma_aggressors(stop_evt, agg)

    k_deltas = [t["ref_kernel_mean_ns"] - t["neon_kernel_mean_ns"] for t in trials]
    h_deltas = [t["ref_hook_mean_ns"] - t["neon_hook_mean_ns"] for t in trials]
    k_ref_med = statistics.median([t["ref_kernel_mean_ns"] for t in trials])
    k_neon_med = statistics.median([t["neon_kernel_mean_ns"] for t in trials])
    h_ref_med = statistics.median([t["ref_hook_mean_ns"] for t in trials])
    h_neon_med = statistics.median([t["neon_hook_mean_ns"] for t in trials])
    agg_ref_med = statistics.median([t["ref_agg_drone_hz"] for t in trials])
    agg_neon_med = statistics.median([t["neon_agg_drone_hz"] for t in trials])

    summary = {
        "n_pairs": n_pairs,
        "ticks_per_trial": ticks_per_trial,
        "drone_ticks_per_trial": ticks_per_trial * N_DRONES,
        "uma_contend_procs": 4,
        "uma_working_set_mib": 256,
        "kernel_ref_median_ns": round(k_ref_med, 1),
        "kernel_neon_median_ns": round(k_neon_med, 1),
        "kernel_speedup_x": round(k_ref_med / max(k_neon_med, 1.0), 4),
        "kernel_delta_pct": round((k_neon_med - k_ref_med) / max(k_ref_med, 1.0) * 100.0, 2),
        "kernel_wins": sum(1 for d in k_deltas if d > 0.0),
        "kernel_exact_sign_flip_p": round(exact_paired_sign_flip_p(k_deltas), 6),
        "total_hook_ref_median_ns": round(h_ref_med, 1),
        "total_hook_neon_median_ns": round(h_neon_med, 1),
        "total_hook_speedup_x": round(h_ref_med / max(h_neon_med, 1.0), 4),
        "total_hook_delta_pct": round((h_neon_med - h_ref_med) / max(h_ref_med, 1.0) * 100.0, 2),
        "total_hook_wins": sum(1 for d in h_deltas if d > 0.0),
        "total_hook_exact_sign_flip_p": round(exact_paired_sign_flip_p(h_deltas), 6),
        "pre_commit_p50_ref_us": round(statistics.median([t["ref_pre_commit_p50_us"] for t in trials]), 3),
        "pre_commit_p50_neon_us": round(statistics.median([t["neon_pre_commit_p50_us"] for t in trials]), 3),
        "pre_commit_p95_ref_us": round(statistics.median([t["ref_pre_commit_p95_us"] for t in trials]), 3),
        "pre_commit_p95_neon_us": round(statistics.median([t["neon_pre_commit_p95_us"] for t in trials]), 3),
        "aggregate_drone_hz_ref_median": round(agg_ref_med, 1),
        "aggregate_drone_hz_neon_median": round(agg_neon_med, 1),
        "aggregate_rt_factor_neon": round(agg_neon_med / 8000.0, 2),
    }

    payload = {
        "provenance": "live_32drone_elodin_pre_commit_neon_simd_measured",
        "kernel_tag": "axis_a_neon_simd_v1_f64x2_fma_free",
        "live_elodin_0bit_parity": parity,
        "paired_uma_benchmark": summary,
        "trials": trials,
    }
    out_p = ROOT / "evidence/live_32drone_neon_elodin.json"
    out_p.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    print(
        f"\nSUMMARY: kernel {k_ref_med:.1f} -> {k_neon_med:.1f} ns ({summary['kernel_speedup_x']:.3f}x, "
        f"{summary['kernel_delta_pct']:+.1f}%, {summary['kernel_wins']}/{n_pairs} wins, p={summary['kernel_exact_sign_flip_p']}) | "
        f"hook {h_ref_med:.1f} -> {h_neon_med:.1f} ns ({summary['total_hook_speedup_x']:.3f}x, "
        f"{summary['total_hook_delta_pct']:+.1f}%, {summary['total_hook_wins']}/{n_pairs} wins, p={summary['total_hook_exact_sign_flip_p']}) | "
        f"agg {agg_neon_med:,.0f} drone-Hz ({summary['aggregate_rt_factor_neon']:.1f}x RT)"
    )
    print(f"Saved {out_p}!")


if __name__ == "__main__":
    if len(sys.argv) == 6 and sys.argv[1] == "--single-trial":
        res = run_live_32drone_elodin(
            symbol=sys.argv[2],
            ticks=int(sys.argv[3]),
            warmup_skip_ticks=int(sys.argv[4]),
        )
        pathlib.Path(sys.argv[5]).write_text(json.dumps(res), encoding="utf-8")
    else:
        main()
