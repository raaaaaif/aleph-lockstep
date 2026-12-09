"""Alive2-style 0-Bit BLAKE3 Witness Equivalence + 4x64 MiB UMA Latency Gate (Axis A)."""

from __future__ import annotations

import ctypes
import os
import pathlib
import socket
import subprocess
import sys
import tempfile
from typing import Any

from tcb.config import REPO_ROOT

PR_BF_DIR = pathlib.Path(
    "/Users/raaifbokhari/.gemini/antigravity/scratch/elodin-pr-worktree/examples/betaflight-sitl"
)
FC_WORKER = REPO_ROOT / "target/release/lockstep-fc-worker"


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def record_shm_witness(dylib_path: pathlib.Path, out_trace: pathlib.Path, ticks: int = 8000) -> str:
    """Run live 8 kHz 128B SHM pre_commit simulation with `dylib_path` and return 256-bit BLAKE3 root."""
    if str(PR_BF_DIR) not in sys.path:
        sys.path.insert(0, str(PR_BF_DIR))
    import elodin as el
    import jax.numpy as jnp
    import sensors
    import sim

    tmpdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_witgate_"))
    shm_path = tmpdir / "wit.shm"
    fc_proc = subprocess.Popen(
        [str(FC_WORKER), str(shm_path), "1"],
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
        os.environ["ALEPH_LS_SKIP_METRICS_TICKS"] = "200"
        os.environ["ELODIN_SIM_WARMUP_TICKS"] = "200"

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
        plan = w.prepare_witness(
            {"exchange": batch},
            channels={
                "betaflight.fdm": (batch, 144),
                "betaflight.rc": (batch, 40),
                "betaflight.motors": (batch, 32),
            },
            external={"betaflight.servo_reply": (batch, 16)},
            stages=["after_systems", "after_hook:0", "after_commit"],
        )
        trace = el.DeterminismTrace(str(out_trace), plan, raw=True)
        hook = el.NativeStepHook.load(
            str(dylib_path),
            input=batch,
            symbol="aleph_shm_lockstep_step",
            workers=1,
        )
        sys.argv = ["witness_gate.py", "run", f"127.0.0.1:{_free_port()}"]
        w.run(
            sys_fn,
            simulation_rate=8000.0,
            max_ticks=ticks,
            generate_real_time=False,
            interactive=False,
            pre_commit=[hook],
            determinism_trace=trace,
        )
        info = el.determinism.inspect(str(out_trace))
        return str((info.get("trailer") or {}).get("root", ""))
    finally:
        sys.argv = old_argv
        os.environ.clear()
        os.environ.update(old_env)
        try:
            fc_proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            fc_proc.terminate()
        for p in tmpdir.glob("*"):
            p.unlink(missing_ok=True)
        tmpdir.rmdir()


def verify_zero_bit_witness_and_uma(
    candidate_dylib: pathlib.Path,
    ref_trace: pathlib.Path,
    *,
    ticks: int = 8000,
    uma_iters: int = 80000,
    uma_trials: int = 5,
    aggressors: int = 4,
) -> dict[str, Any]:
    """Gate an Axis-A candidate: MUST pass 0-bit BLAKE3 witness identity against `ref_trace`
    AND measure paired 4x64 MiB UMA marshal latency across `uma_trials` repeats."""
    import elodin as el

    cand_trace = pathlib.Path(tempfile.mktemp(prefix="aleph_cand_", suffix=".eldet"))
    try:
        cand_root = record_shm_witness(candidate_dylib, cand_trace, ticks=ticks)
        cmp = el.determinism.compare(str(ref_trace), str(cand_trace), stop_at_first=True)
        identical = bool(cmp.get("identical", False))
        first_mismatch = cmp.get("first_mismatch")
    finally:
        cand_trace.unlink(missing_ok=True)

    # Measure UMA marshal latency under 4x64 MiB contention via C-ABI export
    lib = ctypes.CDLL(str(candidate_dylib))
    lib.aleph_bench_marshal_uma.argtypes = [
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.POINTER(ctypes.c_double),
        ctypes.POINTER(ctypes.c_double),
        ctypes.POINTER(ctypes.c_double),
        ctypes.POINTER(ctypes.c_double),
        ctypes.POINTER(ctypes.c_uint32),
    ]
    lib.aleph_bench_marshal_uma.restype = ctypes.c_int32

    trial_p99s: list[float] = []
    trial_p95s: list[float] = []
    trial_p50s: list[float] = []
    all_bit_exact = True
    for _ in range(uma_trials):
        p50 = ctypes.c_double(0.0)
        p95 = ctypes.c_double(0.0)
        p99 = ctypes.c_double(0.0)
        mx = ctypes.c_double(0.0)
        ex = ctypes.c_uint32(0)
        lib.aleph_bench_marshal_uma(
            uma_iters,
            aggressors,
            ctypes.byref(p50),
            ctypes.byref(p95),
            ctypes.byref(p99),
            ctypes.byref(mx),
            ctypes.byref(ex),
        )
        trial_p50s.append(round(p50.value, 2))
        trial_p95s.append(round(p95.value, 2))
        trial_p99s.append(round(p99.value, 2))
        if ex.value != 1:
            all_bit_exact = False

    return {
        "witness_identical": identical and all_bit_exact,
        "unit_bit_exact": all_bit_exact,
        "witness_root": cand_root,
        "first_mismatch": first_mismatch,
        "uma_trials": uma_trials,
        "uma_aggressors": aggressors,
        "uma_p50_ns_trials": trial_p50s,
        "uma_p95_ns_trials": trial_p95s,
        "uma_p99_ns_trials": trial_p99s,
        "uma_p99_mean_ns": round(sum(trial_p99s) / max(len(trial_p99s), 1), 2),
        "uma_p95_mean_ns": round(sum(trial_p95s) / max(len(trial_p95s), 1), 2),
        "uma_p50_mean_ns": round(sum(trial_p50s) / max(len(trial_p50s), 1), 2),
    }
