#!/usr/bin/env python3
"""Build merged 3-entity Elodin DB (Real Quad vs Stock SITL vs Meta v2 Twin) and capture native Metal 3D PNG."""

from dataclasses import dataclass, field
import math
import os
import pathlib
import shutil
import socket
import subprocess
import sys
import time
import typing as ty
from typing import Any

import elodin as el
import jax.numpy as jnp
import numpy as np

RollDps = ty.Annotated[el.jax.Array, el.Component("roll_dps", el.ComponentType.F64)]
PitchDps = ty.Annotated[el.jax.Array, el.Component("pitch_dps", el.ComponentType.F64)]
ErrDps = ty.Annotated[el.jax.Array, el.Component("err_dps", el.ComponentType.F64)]
DummyClock = ty.Annotated[el.jax.Array, el.Component("overlay_clock", el.ComponentType.F64)]


@dataclass
class OverlayDrone(el.Archetype):
    world_pos: el.WorldPos = field(
        default_factory=lambda: el.SpatialTransform(
            linear=jnp.zeros(3, dtype=jnp.float64),
            angular=el.Quaternion.identity(),
        )
    )
    roll_dps: RollDps = field(default_factory=lambda: jnp.float64(0.0))
    pitch_dps: PitchDps = field(default_factory=lambda: jnp.float64(0.0))
    err_dps: ErrDps = field(default_factory=lambda: jnp.float64(0.0))
    overlay_clock: DummyClock = field(default_factory=lambda: jnp.float64(0.0))

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from reality.twin_eval_lib import (  # noqa: E402
    RAD_TO_DEG,
    TwinStepInputC,
    TwinStepOutputC,
    load_hook_cdll,
)

ELODIN_BIN = pathlib.Path("/Users/raaifbokhari/Documents/MARGIN-Recovery-Window/.tools/bin/elodin")
ELODIN_DB_BIN = pathlib.Path("/Users/raaifbokhari/Documents/MARGIN-Recovery-Window/.tools/bin/elodin-db")
ELODIN_PY = pathlib.Path("/Users/raaifbokhari/Documents/MARGIN-Recovery-Window/.venv/bin/python")
HOOK_DYLIB = ROOT / "target/release/liblockstep_hook.dylib"
DB_DIR = ROOT / "saved_dbs/aleph_lockstep_overlay_db"
OUT_PNG = ROOT / "docs/media/elodin_native_3d_overlay.png"


def _free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _quat_step(q: np.ndarray, omega_rps: np.ndarray, dt: float) -> np.ndarray:
    """Integrate quaternion [x, y, z, w] by body angular rate omega_rps."""
    wx, wy, wz = float(omega_rps[0]), float(omega_rps[1]), float(omega_rps[2])
    qx, qy, qz, qw = float(q[0]), float(q[1]), float(q[2]), float(q[3])
    dx = 0.5 * (qw * wx + qy * wz - qz * wy)
    dy = 0.5 * (qw * wy - qx * wz + qz * wx)
    dz = 0.5 * (qw * wz + qx * wy - qy * wx)
    dw = 0.5 * (-qx * wx - qy * wy - qz * wz)
    qn = np.array([qx + dx * dt, qy + dy * dt, qz + dz * dt, qw + dw * dt], dtype=np.float64)
    nrm = float(np.linalg.norm(qn))
    return qn / max(nrm, 1e-12)


def build_overlay_db() -> pathlib.Path:
    # Use Blind Sealed aggressive freestyle flight bf_2026_fpvpidlab_04 (where Meta v2 cut RMSE 46.7%!)
    npz_path = ROOT / "target/decoded_sealed/bf_2026_fpvpidlab_04.npz"
    d = np.load(npz_path, allow_pickle=False)
    n = min(len(d["time_us"]), 6000)
    dt_us = d["dt_us"][:n].astype(np.float32)
    gyro_dps = (d["gyro_rad_s"][:n] * RAD_TO_DEG).astype(np.float32)
    sp_dps = (d["sp_rad_s"][:n] * RAD_TO_DEG).astype(np.float32)
    rc = d["rc"][:n].astype(np.float32)
    motors = d["motors"][:n].astype(np.float32)
    med_dt = float(np.median(dt_us[1:]))
    thr = np.clip((rc[:, 3] - 1000.0) / 1000.0, 0.0, 1.0).astype(np.float32)
    jit = np.abs(dt_us - med_dt).astype(np.float32)

    lib = load_hook_cdll(HOOK_DYLIB)
    in_arr = (TwinStepInputC * n)()
    out_base = (TwinStepOutputC * n)()
    out_champ = (TwinStepOutputC * n)()
    for i in range(n):
        in_arr[i].tick = i
        in_arr[i].dt_s = float(np.clip(dt_us[i] * 1e-6, 1e-5, 0.05))
        for a in range(3):
            in_arr[i].setpoint_dps[a] = float(sp_dps[i, a])
        in_arr[i].throttle = float(thr[i])
        for m in range(4):
            in_arr[i].motors[m] = float(motors[i, m])
        if i == 0:
            for a in range(3):
                in_arr[i].prev_gyro_dps[a] = float(gyro_dps[0, a])
        in_arr[i].vbat_v = 15.2
        in_arr[i].jitter_us = float(jit[i])

    lib.aleph_twin_eval_baseline_batch(in_arr, out_base, n)
    lib.aleph_twin_eval_batch(in_arr, out_champ, n)

    # Pick dynamic 400-tick segment at 100 Hz (4.0 seconds of dramatic freestyle rolls!)
    stride = max(1, int(round(0.01 / max(med_dt * 1e-6, 1e-4))))
    idxs = list(range(0, n, stride))[:450]

    # Precompute 3 synchronized trajectories (integrated attitudes + forward flight track with gentle separation)
    q_real = np.array([0.0, 0.0, 0.0, 1.0])
    q_base = np.array([0.0, 0.0, 0.0, 1.0])
    q_ch = np.array([0.0, 0.0, 0.0, 1.0])
    p_real = np.array([0.0, 0.0, 2.5])
    p_base = np.array([0.0, -0.5, 2.5])
    p_ch = np.array([0.0, 0.5, 2.5])

    trace_rows: list[dict[str, Any]] = []
    dt_step = 0.01
    for step_k, idx in enumerate(idxs):
        gr = gyro_dps[idx].astype(np.float64)
        gb = np.array([out_base[idx].pred_gyro_dps[a] for a in range(3)], dtype=np.float64)
        gc = np.array([out_champ[idx].pred_gyro_dps[a] for a in range(3)], dtype=np.float64)
        q_real = _quat_step(q_real, gr / RAD_TO_DEG, dt_step)
        q_base = _quat_step(q_base, gb / RAD_TO_DEG, dt_step)
        q_ch = _quat_step(q_ch, gc / RAD_TO_DEG, dt_step)

        t = step_k * dt_step
        fwd_x = 3.2 * t
        lat_r = 0.8 * math.sin(1.4 * t) + 0.002 * gr[0]
        alt_r = 2.4 + 0.5 * math.sin(0.9 * t)
        p_real = np.array([fwd_x, lat_r, alt_r])
        p_base = np.array([fwd_x, lat_r - 0.55 + 0.004 * (gb[0] - gr[0]), alt_r + 0.002 * (gb[1] - gr[1])])
        p_ch = np.array([fwd_x, lat_r + 0.55 + 0.004 * (gc[0] - gr[0]), alt_r + 0.002 * (gc[1] - gr[1])])

        trace_rows.append(
            {
                "real_wp": np.concatenate([q_real, p_real]),
                "base_wp": np.concatenate([q_base, p_base]),
                "ch_wp": np.concatenate([q_ch, p_ch]),
                "gr": gr,
                "gb": gb,
                "gc": gc,
                "err_b": float(np.linalg.norm(gb - gr) / math.sqrt(3.0)),
                "err_c": float(np.linalg.norm(gc - gr) / math.sqrt(3.0)),
            }
        )

    # Record into a real elodin-db v0.22.0 via World.run + pre_commit!
    if DB_DIR.exists():
        shutil.rmtree(DB_DIR)
    DB_DIR.parent.mkdir(parents=True, exist_ok=True)

    w = el.World()
    e_real = w.spawn(OverlayDrone(), name="real_quad")
    e_base = w.spawn(OverlayDrone(), name="stock_sitl")
    e_ch = w.spawn(OverlayDrone(), name="meta_v1")
    ents = [e_real, e_base, e_ch]

    @el.map
    def noop_step(x: DummyClock) -> DummyClock:
        return x + 0.01

    batch = w.prepare_batch(
        {
            "world_pos": w.prepare_component("world_pos", ents, access="write"),
            "roll_dps": w.prepare_component("roll_dps", ents, access="write"),
            "pitch_dps": w.prepare_component("pitch_dps", ents, access="write"),
            "err_dps": w.prepare_component("err_dps", ents, access="write"),
        }
    )

    def feed_overlay(tick: int, ctx: Any) -> None:
        r = trace_rows[min(tick, len(trace_rows) - 1)]
        with ctx.batch(batch) as view:
            view.world_pos[0] = r["real_wp"]
            view.world_pos[1] = r["base_wp"]
            view.world_pos[2] = r["ch_wp"]
            view.roll_dps[0] = r["gr"][0]
            view.roll_dps[1] = r["gb"][0]
            view.roll_dps[2] = r["gc"][0]
            view.pitch_dps[0] = r["gr"][1]
            view.pitch_dps[1] = r["gb"][1]
            view.pitch_dps[2] = r["gc"][1]
            view.err_dps[0] = 0.0
            view.err_dps[1] = r["err_b"]
            view.err_dps[2] = r["err_c"]

    old_argv = list(sys.argv)
    try:
        sys.argv = ["render_elodin_3d_overlay.py", "run", f"127.0.0.1:{_free_port()}"]
        w.run(
            noop_step,
            simulation_rate=100.0,
            max_ticks=len(trace_rows),
            generate_real_time=False,
            interactive=False,
            db_path=str(DB_DIR),
            pre_commit=[feed_overlay],
        )
    finally:
        sys.argv = old_argv
    print(f"[3d] Built real elodin-db overlay at {DB_DIR} ({len(trace_rows)} ticks)")
    return DB_DIR


def _find_elodin_window_id() -> int | None:
    swift_probe = r'''
import CoreGraphics
import Foundation
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for w in list {
    let owner = (w[kCGWindowOwnerName as String] as? String) ?? ""
    let b = w[kCGWindowBounds as String] as? [String: Any]
    let width = (b?["Width"] as? Double) ?? 0
    if owner.lowercased().contains("elodin") && width > 400 {
        if let wid = w[kCGWindowNumber as String] as? Int {
            print(wid)
            break
        }
    }
}
'''
    res = subprocess.run(["swift", "-e", swift_probe], capture_output=True, text=True, timeout=15)
    if res.returncode == 0 and res.stdout.strip().isdigit():
        return int(res.stdout.strip())
    return None


def capture_metal_editor(db_dir: pathlib.Path, kdl_path: pathlib.Path) -> bool:
    env = os.environ.copy()
    env["PATH"] = f"{ELODIN_BIN.parent}:{ELODIN_PY.parent}:{env.get('PATH', '')}"

    ed_proc = subprocess.Popen(
        [str(ELODIN_BIN), "editor", str(db_dir), "--schematic", str(kdl_path), "--offline"],
        cwd=str(ROOT),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        wid = None
        for _ in range(24):
            time.sleep(0.5)
            subprocess.run(
                [
                    "osascript",
                    "-e",
                    'tell application "System Events" to repeat with p in (every process whose name contains "elodin")'
                    "\nset frontmost of p to true\ntry\nset position of window 1 of p to {60, 48}\nset size of window 1 of p to {1440, 860}\nend try\nend repeat",
                ],
                capture_output=True,
            )
            wid = _find_elodin_window_id()
            if wid is not None:
                break
        time.sleep(5.0)
        OUT_PNG.parent.mkdir(parents=True, exist_ok=True)
        if wid is not None:
            r = subprocess.run(["screencapture", "-x", "-o", "-l", str(wid), str(OUT_PNG)], check=False)
            if r.returncode == 0 and OUT_PNG.exists() and OUT_PNG.stat().st_size > 20_000:
                print(f"[3d] Captured native Metal Elodin Editor window ({OUT_PNG.stat().st_size:,} B) -> {OUT_PNG}")
                return True
        print("[3d] Window capture fallback skipped or unavailable.")
        return False
    finally:
        ed_proc.terminate()
        try:
            ed_proc.wait(timeout=3.0)
        except subprocess.TimeoutExpired:
            ed_proc.kill()


def main() -> None:
    db_dir = build_overlay_db()
    # Verify schematic emits clean KDL and persist observatory/overlay.kdl
    kdl = subprocess.check_output([str(ELODIN_PY), str(ROOT / "observatory/schematic.py")], text=True)
    assert "viewport" in kdl and "graph" in kdl, "Schematic KDL emit failed!"
    kdl_path = ROOT / "observatory/overlay.kdl"
    kdl_path.write_text(kdl, encoding="utf-8")
    print(f"[3d] Schematic KDL verified ({len(kdl)} chars) -> {kdl_path}")
    capture_metal_editor(db_dir, kdl_path)


if __name__ == "__main__":
    main()
