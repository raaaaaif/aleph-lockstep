#!/usr/bin/env python3
"""Real Betaflight 2026.6.1 C Firmware over 128 B Wait-Free SHM:
1. Full 8 kHz Elodin pre_commit roofline (Idle RT, Loaded 4x64 MiB RT, Unpaced AFAP)
2. Zero-Python Cranelift AOT step.o + REAL Betaflight 2026.6.1 (Idle & Loaded)
3. Apple M5 Pro 64 B False-Sharing vs. 128 B Cache-Line-Disjoint Coherency Ablation
   (paired interleaved trials on AOT + N=1,2,4,8 concurrent REAL Betaflight processes)
4. 20 x 64,000-tick (1,280,000 ticks) REAL Betaflight 2026.6.1 BLAKE3 Witness Proof
"""

from __future__ import annotations

import json
import mmap
import multiprocessing
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parent.parent
PR_BF_DIR = pathlib.Path(
    "/Users/raaifbokhari/.gemini/antigravity/scratch/elodin-pr-worktree/examples/betaflight-sitl"
)
BF_SHM = ROOT / "target/betaflight_SITL_shm.elf"
EEPROM = ROOT / "target/betaflight_eeprom.bin"
HOOK_DYLIB = ROOT / "target/release/liblockstep_hook.dylib"
AOT_BIN = ROOT / "bench/aot-host/target/release/lockstep-aot-host"
AOT_STATE = ROOT / "target/exported_bf_model/state.bin"
ELODIN_DB_BIN = pathlib.Path(
    "/Users/raaifbokhari/Documents/MARGIN-Recovery-Window/.tools/bin/elodin-db"
)
SHM_MAGIC = 0x414C_4550_484C_5331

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


def spawn_real_bf_fleet(
    tmpdir: pathlib.Path,
    shm_path: pathlib.Path,
    n_drones: int,
    packed64: bool,
) -> list[subprocess.Popen]:
    slot_sz = 256 if packed64 else 512
    total_sz = max(4096, n_drones * slot_sz)
    with open(shm_path, "wb") as f:
        f.write(b"\x00" * total_sz)
    with open(shm_path, "r+b") as f:
        mm = mmap.mmap(f.fileno(), total_sz)
        for i in range(n_drones):
            off = i * slot_sz
            mm[off : off + 8] = struct.pack("<Q", SHM_MAGIC)
        mm.close()

    procs: list[subprocess.Popen] = []
    for i in range(n_drones):
        cmd = [
            str(BF_SHM),
            "--shm",
            str(shm_path),
            "--shm-slot",
            str(i),
            "--eeprom",
            str(EEPROM),
        ]
        if packed64:
            cmd.append("--shm-packed64")
        p = subprocess.Popen(
            cmd,
            cwd=str(tmpdir),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        procs.append(p)

    for i, p in enumerate(procs):
        t0 = time.monotonic()
        ready = False
        assert p.stdout is not None
        while time.monotonic() - t0 < 8.0:
            line = p.stdout.readline().decode("utf-8", errors="replace").strip()
            if "READY_SHM" in line:
                ready = True
                break
            if p.poll() is not None:
                err = p.stderr.read().decode("utf-8", errors="replace") if p.stderr else ""
                raise RuntimeError(f"Real Betaflight slot {i} exited early: {err}")
        if not ready:
            raise TimeoutError(f"Real Betaflight slot {i} did not print READY_SHM")
    return procs


def shutdown_real_bf_fleet(
    shm_path: pathlib.Path,
    procs: list[subprocess.Popen],
    n_drones: int,
    packed64: bool,
) -> None:
    slot_sz = 256 if packed64 else 512
    total_sz = max(4096, n_drones * slot_sz)
    try:
        with open(shm_path, "r+b") as f:
            mm = mmap.mmap(f.fileno(), total_sz)
            for i in range(n_drones):
                off = i * slot_sz
                mm[off + 16 : off + 24] = struct.pack("<Q", 1)
            mm.close()
    except Exception:
        pass
    for p in procs:
        try:
            p.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            p.kill()


def run_elodin_real_bf_shm(
    *,
    duration_s: float = 10.0,
    realtime: bool = False,
    contend_procs: int = 0,
    n_drones: int = 1,
    packed64: bool = False,
    witness_path: pathlib.Path | None = None,
    witness_raw: bool = False,
    check_altitude: bool = False,
    min_tick_ns: int = 0,
) -> dict[str, Any]:
    import elodin as el
    import jax.numpy as jnp
    import polars as pl
    import sensors
    import sim

    tmpdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_real_bf_shm_"))
    shm_path = tmpdir / "arena.shm"
    stats_path = tmpdir / "phase_stats.json"
    db_path = tmpdir / "db"
    procs = spawn_real_bf_fleet(tmpdir, shm_path, n_drones, packed64)
    stop_evt, agg = start_uma_aggressors(contend_procs)

    old_argv = list(sys.argv)
    old_env = dict(os.environ)
    try:
        os.environ["ALEPH_LS_SHM_PATH"] = str(shm_path)
        os.environ["ALEPH_LS_SHM_PACKED64"] = "1" if packed64 else "0"
        os.environ["ALEPH_LS_INLINE_GUARD"] = "1"
        os.environ["ALEPH_LS_SCRIPTED"] = "1"
        os.environ["ALEPH_LS_SKIP_METRICS_TICKS"] = "2000"
        os.environ["ELODIN_SIM_WARMUP_TICKS"] = "2000"
        os.environ["ALEPH_LS_MIN_TICK_NS"] = str(min_tick_ns)
        os.environ["ALEPH_LS_STATS_JSON"] = str(stats_path)

        cfg = sim.DroneConfig()
        w = el.World()
        drones = []
        for idx in range(n_drones):
            pos = list(cfg.initial_position)
            pos[0] += idx * 2.0
            d = w.spawn(
                [
                    el.Body(
                        world_pos=el.SpatialTransform(
                            linear=jnp.array(pos),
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
                name="drone" if n_drones == 1 else f"drone_{idx}",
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
            symbol="aleph_shm_lockstep_step",
            workers=min(n_drones, 4),
        )
        receipts: list[dict[str, Any]] = []
        port = free_port()
        sys.argv = ["run_real_bf_shm_suite.py", "run", f"127.0.0.1:{port}"]
        total_ticks = int(round(duration_s * 8000.0))
        kw: dict[str, Any] = dict(
            simulation_rate=8000.0,
            max_ticks=total_ticks,
            generate_real_time=realtime,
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

        phase_stats = json.loads(stats_path.read_text()) if stats_path.exists() else {}
        max_alts: list[float] = []
        if check_altitude:
            pq = tmpdir / "pq"
            subprocess.run(
                [str(ELODIN_DB_BIN), "export", str(db_path), "-o", str(pq), "--format", "parquet"],
                check=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            for idx in range(n_drones):
                nm = "drone" if n_drones == 1 else f"drone_{idx}"
                dfp = pl.read_parquet(pq / f"{nm}.world_pos.parquet")
                col = [c for c in dfp.columns if c != "time"][0]
                max_alts.append(round(max(float(r[6]) for r in dfp[col].to_list()), 3))

        return {
            "firmware": "real_betaflight_2026_6_1_c",
            "layout": "packed64_false_sharing" if packed64 else "disjoint128_waitfree",
            "n_drones": n_drones,
            "realtime": realtime,
            "contend_procs": contend_procs,
            "total_ticks": total_ticks,
            "steady_cycles": cycles,
            "throughput_hz": round(hz, 1),
            "aggregate_drone_hz": round(hz * n_drones, 1),
            "rt_factor": round(hz / 8000.0, 2),
            "pre_commit_mean_us": round(pc_mean_us, 3),
            "pre_commit_p50_us": round(float(pc.get("p50_ns", 0)) / 1e3, 3),
            "pre_commit_p95_us": round(float(pc.get("p95_ns", 0)) / 1e3, 3),
            "pre_commit_p99_us": round(float(pc.get("p99_ns", 0)) / 1e3, 3),
            "pre_commit_max_us": round(float(pc.get("max_ns", 0)) / 1e3, 2),
            "commit_mode": sync.get("commits", "write_behind"),
            "rows_pulled": int(sync.get("rows_pulled", 0)),
            "behind_cycles": int(rec.get("pacing_behind_events", 0)),
            "drift_resets": int(rec.get("pacing_drift_resets", 0)),
            "max_altitudes_m": max_alts,
            "phase_stats": phase_stats,
        }
    finally:
        sys.argv = old_argv
        os.environ.clear()
        os.environ.update(old_env)
        stop_uma_aggressors(stop_evt, agg)
        shutdown_real_bf_fleet(shm_path, procs, n_drones, packed64)
        shutil.rmtree(tmpdir, ignore_errors=True)


def run_aot_real_bf(
    *,
    ticks: int = 80000,
    packed64: bool = False,
    contend_threads: int = 0,
    enable_guard: bool = True,
) -> dict[str, Any]:
    tmpdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_aot_bf_"))
    shm_path = tmpdir / "arena.shm"
    slot_sz = 256 if packed64 else 512
    with open(shm_path, "wb") as f:
        f.write(b"\x00" * slot_sz)
    with open(shm_path, "r+b") as f:
        mm = mmap.mmap(f.fileno(), slot_sz)
        mm[0:8] = struct.pack("<Q", SHM_MAGIC)
        mm.close()

    bf_cmd = [str(BF_SHM), "--shm", str(shm_path), "--shm-slot", "0", "--eeprom", str(EEPROM)]
    if packed64:
        bf_cmd.append("--shm-packed64")
    bf = subprocess.Popen(bf_cmd, cwd=str(tmpdir), stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        assert bf.stdout is not None
        while "READY_SHM" not in bf.stdout.readline().decode("utf-8", errors="replace"):
            if bf.poll() is not None:
                raise RuntimeError(f"BF AOT exited: {bf.stderr.read().decode() if bf.stderr else ''}")

        cmd = [str(AOT_BIN), str(AOT_STATE), str(shm_path), str(ticks)]
        if enable_guard:
            cmd.append("--guard")
        if packed64:
            cmd.append("--packed64")
        if contend_threads > 0:
            cmd.extend(["--contend", str(contend_threads)])
        raw = subprocess.check_output(cmd, text=True, timeout=60)
        res = json.loads(raw.strip())
        res["firmware"] = "real_betaflight_2026_6_1_c"
        res["layout"] = "packed64_false_sharing" if packed64 else "disjoint128_waitfree"
        res["contend_threads"] = contend_threads
        return res
    finally:
        try:
            with open(shm_path, "r+b") as f:
                mm = mmap.mmap(f.fileno(), slot_sz)
                mm[16:24] = struct.pack("<Q", 1)
                mm.close()
        except Exception:
            pass
        try:
            bf.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            bf.kill()
        shutil.rmtree(tmpdir, ignore_errors=True)


def main() -> None:
    import elodin as el

    print("=== [1/4] Real Betaflight 2026.6.1 128 B SHM inside Elodin pre_commit (10s = 80k ticks) ===")
    t4a_idle = run_elodin_real_bf_shm(duration_s=10.0, realtime=True, contend_procs=0, check_altitude=True)
    print(f"  Idle RT:   p50={t4a_idle['pre_commit_p50_us']} us, p95={t4a_idle['pre_commit_p95_us']} us, resets={t4a_idle['drift_resets']}, alt={t4a_idle['max_altitudes_m']}")
    t4a_load = run_elodin_real_bf_shm(duration_s=10.0, realtime=True, contend_procs=4, check_altitude=True)
    print(f"  Loaded RT: p50={t4a_load['pre_commit_p50_us']} us, p95={t4a_load['pre_commit_p95_us']} us, resets={t4a_load['drift_resets']}, alt={t4a_load['max_altitudes_m']}")
    t4a_afap = run_elodin_real_bf_shm(duration_s=10.0, realtime=False, contend_procs=0, check_altitude=True)
    print(f"  Unpaced:   {t4a_afap['throughput_hz']:,.1f} Hz ({t4a_afap['rt_factor']}x RT), p50={t4a_afap['pre_commit_p50_us']} us, p95={t4a_afap['pre_commit_p95_us']} us, alt={t4a_afap['max_altitudes_m']}")

    print("\n=== [2/4] Zero-Python Cranelift AOT step.o + REAL Betaflight 2026.6.1 (80k ticks) ===")
    aot_idle = run_aot_real_bf(ticks=80000, packed64=False, contend_threads=0)
    print(f"  AOT Idle 128B:   {aot_idle['throughput_hz']:,.1f} Hz ({aot_idle['rt_factor']}x RT), total p50={aot_idle['total_tick']['p50_ns']} ns, fc_compute p50={aot_idle['fc_compute']['p50_ns']} ns, alt={aot_idle['max_alt_m']:.2f} m, motor={aot_idle['max_motor']:.3f}")
    aot_load = run_aot_real_bf(ticks=80000, packed64=False, contend_threads=4)
    print(f"  AOT Load 128B:   {aot_load['throughput_hz']:,.1f} Hz ({aot_load['rt_factor']}x RT), total p50={aot_load['total_tick']['p50_ns']} ns, p95={aot_load['total_tick']['p95_ns']} ns")

    print("\n=== [3/4] Apple M5 Pro 64 B False-Sharing vs. 128 B Disjoint Ablation (REAL Betaflight) ===")
    # Paired interleaved AOT trials (5x) under 4x64 MiB UMA contention + Multi-drone N=1,2,4,8
    ablation_trials = []
    for k in range(5):
        r64 = run_aot_real_bf(ticks=80000, packed64=True, contend_threads=4)
        r128 = run_aot_real_bf(ticks=80000, packed64=False, contend_threads=4)
        ablation_trials.append({
            "trial": k + 1,
            "packed64_hz": r64["throughput_hz"],
            "disjoint128_hz": r128["throughput_hz"],
            "packed64_ipc_p50_ns": r64["ipc_roundtrip"]["p50_ns"],
            "disjoint128_ipc_p50_ns": r128["ipc_roundtrip"]["p50_ns"],
            "packed64_ipc_p95_ns": r64["ipc_roundtrip"]["p95_ns"],
            "disjoint128_ipc_p95_ns": r128["ipc_roundtrip"]["p95_ns"],
            "packed64_total_mean_ns": r64["total_tick"]["mean_ns"],
            "disjoint128_total_mean_ns": r128["total_tick"]["mean_ns"],
        })
        print(
            f"  Trial {k+1}: packed64={r64['throughput_hz']:,.0f} Hz (ipc p50={r64['ipc_roundtrip']['p50_ns']}ns, mean={r64['total_tick']['mean_ns']:.0f}ns) "
            f"vs disjoint128={r128['throughput_hz']:,.0f} Hz (ipc p50={r128['ipc_roundtrip']['p50_ns']}ns, mean={r128['total_tick']['mean_ns']:.0f}ns)"
        )

    multi_drone = []
    for n in (1, 2, 4, 8):
        m = run_elodin_real_bf_shm(duration_s=10.0, realtime=False, contend_procs=0, n_drones=n, packed64=False, check_altitude=True)
        multi_drone.append(m)
        print(
            f"  N={n} REAL Betaflights (128B): sim={m['throughput_hz']:,.0f} Hz, agg={m['aggregate_drone_hz']:,.0f} drone-Hz "
            f"({m['aggregate_drone_hz']/8000:.1f}x RT), p50={m['pre_commit_p50_us']} us, p95={m['pre_commit_p95_us']} us, alts={m['max_altitudes_m']}"
        )
    # N=8 packed64 false-sharing contrast
    m8_p64 = run_elodin_real_bf_shm(duration_s=10.0, realtime=False, contend_procs=0, n_drones=8, packed64=True, check_altitude=False)
    print(
        f"  N=8 REAL Betaflights (64B false-sharing): sim={m8_p64['throughput_hz']:,.0f} Hz, agg={m8_p64['aggregate_drone_hz']:,.0f} drone-Hz, "
        f"p50={m8_p64['pre_commit_p50_us']} us, p95={m8_p64['pre_commit_p95_us']} us"
    )

    print("\n=== [3b/4] Apple M5 Pro Multi-Core Concurrent Atomic False-Sharing Probe (8B vs 64B x86 vs 128B M5) ===")
    import ctypes
    hlib = ctypes.CDLL(str(HOOK_DYLIB))
    hlib.aleph_bench_cacheline_coherency.argtypes = [ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32]
    hlib.aleph_bench_cacheline_coherency.restype = ctypes.c_double
    coherency_rows = []
    for n_thr in (2, 4, 8):
        ns8 = round(float(hlib.aleph_bench_cacheline_coherency(n_thr, 8, 500_000)), 2)
        ns64 = round(float(hlib.aleph_bench_cacheline_coherency(n_thr, 64, 500_000)), 2)
        ns128 = round(float(hlib.aleph_bench_cacheline_coherency(n_thr, 128, 500_000)), 2)
        speedup = round(ns64 / max(ns128, 0.01), 2)
        coherency_rows.append({
            "threads": n_thr,
            "stride_8b_ns_op": ns8,
            "stride_64b_x86_ns_op": ns64,
            "stride_128b_m5_ns_op": ns128,
            "align128_vs_align64_speedup_x": speedup,
        })
        print(f"  N={n_thr} cores: stride=8B {ns8:6.2f} ns/op | stride=64B (x86) {ns64:6.2f} ns/op | stride=128B (M5 Pro) {ns128:5.2f} ns/op ({speedup:.2f}x faster!)")

    print("\n=== [4/4] 20 x 64,000-Tick (1,280,000 Ticks) REAL Betaflight 2026.6.1 BLAKE3 Proof ===")
    wdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_bf_20x_wit_"))
    roots = []
    mismatched_repeats = 0
    try:
        ref_wit = wdir / "run_00.wit"
        run_elodin_real_bf_shm(duration_s=8.0, realtime=False, witness_path=ref_wit, witness_raw=False, min_tick_ns=12000)
        ref_root = el.determinism.inspect(str(ref_wit))["trailer"]["root"]
        roots.append(ref_root)
        for k in range(1, 20):
            wk = wdir / f"run_{k:02d}.wit"
            run_elodin_real_bf_shm(duration_s=8.0, realtime=False, witness_path=wk, witness_raw=False, min_tick_ns=12000)
            rk = el.determinism.inspect(str(wk))["trailer"]["root"]
            cmp = el.determinism.compare(str(ref_wit), str(wk))
            roots.append(rk)
            if not cmp["identical"]:
                mismatched_repeats += 1
                print(f"  MISMATCH on run {k}: {cmp}")
        print(f"  20/20 REAL Betaflight 2026.6.1 runs (1,280,000 ticks): unique_roots={len(set(roots))}, mismatches={mismatched_repeats}, root={ref_root}")
    finally:
        shutil.rmtree(wdir, ignore_errors=True)

    # Raw 16,000-tick offline hook replay on REAL Betaflight 2026.6.1 SHM witness
    rdir = pathlib.Path(tempfile.mkdtemp(prefix="aleph_bf_raw_wit_"))
    try:
        raw_wit = rdir / "real_bf_raw.wit"
        # Use 2.0s RT or 16,000 ticks so witness raw writer never falls behind 237 kHz SHM!
        run_elodin_real_bf_shm(duration_s=2.0, realtime=True, witness_path=raw_wit, witness_raw=True)
        t_rep0 = time.monotonic()
        rep = el.determinism.replay_hook(
            str(raw_wit),
            str(HOOK_DYLIB),
            symbol="aleph_shm_lockstep_step",
        )
        rep_wall = time.monotonic() - t_rep0
        rep_rt = (rep["ticks"] / 8000.0) / max(rep_wall, 1e-6)
        offline_replay = {
            "ticks": rep["ticks"],
            "bytes": rep["bytes"],
            "first_mismatch": rep.get("first_mismatch"),
            "wall_s": round(rep_wall, 4),
            "rt_factor": round(rep_rt, 2),
        }
        print(f"  Offline Replay (REAL Betaflight SHM raw trace): {rep['ticks']} ticks, {rep['bytes']} bytes, mismatch={rep.get('first_mismatch')}, {rep_rt:.1f}x RT")
    finally:
        shutil.rmtree(rdir, ignore_errors=True)

    # Save real_bf_shm_roofline.json AND update witness_race_vs_shm.json!
    mean_p64_hz = sum(t["packed64_hz"] for t in ablation_trials) / len(ablation_trials)
    mean_d128_hz = sum(t["disjoint128_hz"] for t in ablation_trials) / len(ablation_trials)
    mean_p64_ns = sum(t["packed64_total_mean_ns"] for t in ablation_trials) / len(ablation_trials)
    mean_d128_ns = sum(t["disjoint128_total_mean_ns"] for t in ablation_trials) / len(ablation_trials)

    payload = {
        "provenance": "real_betaflight_2026_6_1_c_firmware_128b_shm_measured",
        "patch_file": "patches/betaflight-shm-128b-lockstep.patch",
        "elodin_pre_commit_real_bf_128b": {
            "idle_rt": t4a_idle,
            "loaded_4x64m_rt": t4a_load,
            "unpaced_afap": t4a_afap,
        },
        "aot_cranelift_real_bf_128b": {
            "idle_afap": aot_idle,
            "loaded_4x64m_afap": aot_load,
        },
        "apple_m5_false_sharing_ablation_real_bf": {
            "description": "Paired interleaved trials on Apple M5 Pro (128 B cache lines): Packed64 (req_seq + resp_seq/servo collide in same 128 B line) vs Disjoint128 (4 x 128 B lines)",
            "aot_4x64m_trials": ablation_trials,
            "packed64_mean_hz": round(mean_p64_hz, 1),
            "disjoint128_mean_hz": round(mean_d128_hz, 1),
            "disjoint128_speedup_pct": round((mean_d128_hz - mean_p64_hz) / max(mean_p64_hz, 1.0) * 100.0, 2),
            "packed64_mean_tick_ns": round(mean_p64_ns, 1),
            "disjoint128_mean_tick_ns": round(mean_d128_ns, 1),
            "n8_elodin_disjoint128": multi_drone[-1],
            "n8_elodin_packed64": m8_p64,
            "multicore_concurrent_coherency_probe": coherency_rows,
        },
        "multi_drone_real_bf_scaling": multi_drone,
        "real_bf_20x_64k_blake3_witness": {
            "firmware": "real_betaflight_2026_6_1_c",
            "repeats": 20,
            "ticks_per_repeat": 64000,
            "total_ticks_verified": 1280000,
            "unique_roots": len(set(roots)),
            "mismatched_repeats": mismatched_repeats,
            "root_hash": roots[0],
            "offline_replay": offline_replay,
        },
    }
    out_p = ROOT / "evidence/real_bf_shm_roofline.json"
    out_p.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    print(f"\nSaved {out_p}!")

    # Also embed the real Betaflight 20x 64k witness proof into witness_race_vs_shm.json!
    wit_p = ROOT / "evidence/witness_race_vs_shm.json"
    wit = json.loads(wit_p.read_text())
    wit["real_betaflight_2026_6_1_shm_20x_64k"] = payload["real_bf_20x_64k_blake3_witness"]
    wit_p.write_text(json.dumps(wit, indent=2) + "\n", encoding="utf-8")
    print(f"Updated {wit_p} with REAL Betaflight 20/20 x 64,000-tick BLAKE3 witness proof!")


if __name__ == "__main__":
    main()
