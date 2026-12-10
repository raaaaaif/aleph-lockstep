"""Shared immutable Sim-to-Real 3-Layer Reality Gap evaluator (`ctypes` -> `lockstep-hook`).

Evaluates any `lockstep-core` `EvolvedRealityTwin` or frozen `BaselineRealityTwin` in strict
FREE-RUNNING open-rollout mode (ZERO teacher-forcing of real gyro after tick 0) across real
physical Betaflight `.bbl`/`.bfl` flights and Swiss UZH-FPV Leica ground-truth sequences.
"""

from __future__ import annotations

import ctypes
import math
import pathlib
from typing import Any

import numpy as np

RAD_TO_DEG = 180.0 / math.pi


class TwinStepInputC(ctypes.Structure):
    _fields_ = [
        ("tick", ctypes.c_uint64),
        ("dt_s", ctypes.c_float),
        ("setpoint_dps", ctypes.c_float * 3),
        ("throttle", ctypes.c_float),
        ("motors", ctypes.c_float * 4),
        ("prev_gyro_dps", ctypes.c_float * 3),
        ("vbat_v", ctypes.c_float),
        ("jitter_us", ctypes.c_float),
    ]


class TwinStepOutputC(ctypes.Structure):
    _fields_ = [
        ("pred_gyro_dps", ctypes.c_float * 3),
        ("pred_phase_lag_ms", ctypes.c_float),
        ("pred_exec_delay_us", ctypes.c_float),
        ("residual_torque_norm", ctypes.c_float),
    ]


def load_hook_cdll(dylib_path: pathlib.Path) -> ctypes.CDLL:
    lib = ctypes.CDLL(str(dylib_path))
    lib.aleph_twin_selftest_digest.argtypes = []
    lib.aleph_twin_selftest_digest.restype = ctypes.c_uint64
    lib.aleph_l4v6_selftest_digest.argtypes = []
    lib.aleph_l4v6_selftest_digest.restype = ctypes.c_uint64
    lib.aleph_batch_kernel_selftest_digest.argtypes = []
    lib.aleph_batch_kernel_selftest_digest.restype = ctypes.c_uint64
    lib.aleph_twin_struct_bytes.argtypes = []
    lib.aleph_twin_struct_bytes.restype = ctypes.c_size_t
    lib.aleph_twin_eval_batch.argtypes = [
        ctypes.POINTER(TwinStepInputC),
        ctypes.POINTER(TwinStepOutputC),
        ctypes.c_size_t,
    ]
    lib.aleph_twin_eval_batch.restype = ctypes.c_uint64
    lib.aleph_twin_eval_baseline_batch.argtypes = [
        ctypes.POINTER(TwinStepInputC),
        ctypes.POINTER(TwinStepOutputC),
        ctypes.c_size_t,
    ]
    lib.aleph_twin_eval_baseline_batch.restype = ctypes.c_uint64
    return lib


def estimate_phase_lag_ms(
    cmd: np.ndarray, resp: np.ndarray, sample_hz: float, max_lag_ms: float = 40.0
) -> float:
    """Normalized slice Pearson cross-correlation phase lag (ms) between command and gyro response."""
    if len(cmd) < 64 or sample_hz <= 10.0:
        return 0.0
    x = cmd.astype(np.float64)
    y = resp.astype(np.float64)
    if float(np.std(x)) < 1.0 or float(np.std(y)) < 1.0:
        return 0.0
    max_shift = max(1, min(int(round(max_lag_ms * 1e-3 * sample_hz)), len(x) // 4))
    best_lag = 0
    best_r = -1e18
    for lag in range(0, max_shift + 1):
        xs = x[: len(x) - lag]
        ys = y[lag:]
        xm = xs - np.mean(xs)
        ym = ys - np.mean(ys)
        den = float(np.linalg.norm(xm) * np.linalg.norm(ym))
        r = float(np.dot(xm, ym) / den) if den > 1e-9 else 0.0
        if r > best_r:
            best_r = r
            best_lag = lag
    if best_r < 0.25:
        return 0.0
    return round(1000.0 * best_lag / sample_hz, 3)


def spectral_psd_stats_db(
    real_g: np.ndarray, pred_g: np.ndarray, sample_hz: float
) -> tuple[float, float]:
    """Return (rmse_gap_db, signed_bias_db = mean(pred_db - real_db)) over 15..min(250 Hz, 0.45*Fs)."""
    n = min(len(real_g), len(pred_g))
    if n < 256 or sample_hz < 60.0:
        return 0.0, 0.0
    gaps: list[float] = []
    biases: list[float] = []
    win = np.hanning(n)
    freqs = np.fft.rfftfreq(n, d=1.0 / sample_hz)
    hi_hz = min(250.0, 0.45 * sample_hz)
    mask = (freqs >= 15.0) & (freqs <= hi_hz)
    if not np.any(mask):
        return 0.0, 0.0
    for ax in (0, 1):
        pr = np.abs(np.fft.rfft((real_g[:n, ax] - np.mean(real_g[:n, ax])) * win)) ** 2
        pp = np.abs(np.fft.rfft((pred_g[:n, ax] - np.mean(pred_g[:n, ax])) * win)) ** 2
        db_r = 10.0 * np.log10(pr[mask] + 1e-3)
        db_p = 10.0 * np.log10(pp[mask] + 1e-3)
        diff = db_p - db_r
        gaps.append(float(np.sqrt(np.mean(diff ** 2))))
        biases.append(float(np.mean(diff)))
    return round(float(np.mean(gaps)), 3), round(float(np.mean(biases)), 3)


def spectral_psd_gap_db(real_g: np.ndarray, pred_g: np.ndarray, sample_hz: float) -> float:
    """Log-spectral power gap (dB) over mid/high dynamic band (15 Hz .. min(250 Hz, 0.45*Fs))."""
    gap_db, _ = spectral_psd_stats_db(real_g, pred_g, sample_hz)
    return gap_db


def evaluate_flight_npz(
    lib: ctypes.CDLL,
    npz_path: pathlib.Path,
    *,
    use_baseline: bool = False,
    max_ticks: int = 12000,
) -> dict[str, Any]:
    """Run strict free-running twin rollout on one decoded real physical flight."""
    d = np.load(npz_path, allow_pickle=False)
    time_us = d["time_us"][:max_ticks]
    dt_us = d["dt_us"][:max_ticks].astype(np.float32)
    gyro_dps = (d["gyro_rad_s"][:max_ticks] * RAD_TO_DEG).astype(np.float32)
    sp_dps = (d["sp_rad_s"][:max_ticks] * RAD_TO_DEG).astype(np.float32)
    rc = d["rc"][:max_ticks].astype(np.float32)
    motors = d["motors"][:max_ticks].astype(np.float32)
    n = len(time_us)
    if n < 32:
        raise ValueError(f"flight too short: {npz_path}")

    med_dt = float(np.median(dt_us[1:])) if n > 2 else 500.0
    sample_hz = 1e6 / max(med_dt, 10.0)
    # Normalize throttle from rcCommand[3] (1000..2000) or mean motor if absent
    thr_raw = rc[:, 3]
    if float(np.max(thr_raw)) > 100.0:
        throttle = np.clip((thr_raw - 1000.0) / 1000.0, 0.0, 1.0).astype(np.float32)
    else:
        throttle = np.clip(np.mean(motors, axis=1), 0.0, 1.0).astype(np.float32)

    jitter_us = np.abs(dt_us - med_dt).astype(np.float32)

    in_arr = (TwinStepInputC * n)()
    out_arr = (TwinStepOutputC * n)()
    for i in range(n):
        in_arr[i].tick = i
        in_arr[i].dt_s = float(np.clip(dt_us[i] * 1e-6, 1e-5, 0.05))
        in_arr[i].setpoint_dps[0] = float(sp_dps[i, 0])
        in_arr[i].setpoint_dps[1] = float(sp_dps[i, 1])
        in_arr[i].setpoint_dps[2] = float(sp_dps[i, 2])
        in_arr[i].throttle = float(throttle[i])
        in_arr[i].motors[0] = float(motors[i, 0])
        in_arr[i].motors[1] = float(motors[i, 1])
        in_arr[i].motors[2] = float(motors[i, 2])
        in_arr[i].motors[3] = float(motors[i, 3])
        # Seed ONLY tick 0; Rust batch evaluator enforces strict free-running feedback for i >= 1
        if i == 0:
            in_arr[i].prev_gyro_dps[0] = float(gyro_dps[0, 0])
            in_arr[i].prev_gyro_dps[1] = float(gyro_dps[0, 1])
            in_arr[i].prev_gyro_dps[2] = float(gyro_dps[0, 2])
        in_arr[i].vbat_v = 15.2
        # Strictly causal lagged jitter (prev tick only) to forbid same-tick identity passthrough
        in_arr[i].jitter_us = float(jitter_us[i - 1]) if i > 0 else 0.0

    fn = lib.aleph_twin_eval_baseline_batch if use_baseline else lib.aleph_twin_eval_batch
    trace_hash = int(fn(in_arr, out_arr, n))

    pred_gyro = np.zeros((n, 3), dtype=np.float64)
    pred_lag = np.zeros(n, dtype=np.float64)
    pred_exec = np.zeros(n, dtype=np.float64)
    for i in range(n):
        pred_gyro[i, 0] = out_arr[i].pred_gyro_dps[0]
        pred_gyro[i, 1] = out_arr[i].pred_gyro_dps[1]
        pred_gyro[i, 2] = out_arr[i].pred_gyro_dps[2]
        pred_lag[i] = out_arr[i].pred_phase_lag_ms
        pred_exec[i] = out_arr[i].pred_exec_delay_us

    real_g = gyro_dps.astype(np.float64)
    sp_g = sp_dps.astype(np.float64)
    err = pred_gyro - real_g
    # Skip initial 16 ticks of startup transient
    sl = slice(16, n)
    rmse_roll = float(np.sqrt(np.mean(err[sl, 0] ** 2)))
    rmse_pitch = float(np.sqrt(np.mean(err[sl, 1] ** 2)))
    rmse_yaw = float(np.sqrt(np.mean(err[sl, 2] ** 2)))
    rmse_3axis = float(np.sqrt(np.mean(err[sl] ** 2)))
    # Normalized RMSE by flight gyro RMS (keeps calm autopilot & 1800 deg/s freestyle fairly weighted)
    signal_rms = float(np.sqrt(np.mean(real_g[sl] ** 2))) + 15.0
    nrmse = rmse_3axis / signal_rms

    # Layer 2: Cyber control-loop phase lag — 100% measured from the dynamic predicted gyro waveform
    # (ZERO credit for self-reported `pred_phase_lag_ms`; eliminates scalar self-report gaming!)
    real_lag_roll = estimate_phase_lag_ms(sp_g[sl, 0], real_g[sl, 0], sample_hz)
    real_lag_pitch = estimate_phase_lag_ms(sp_g[sl, 1], real_g[sl, 1], sample_hz)
    pred_lag_roll = estimate_phase_lag_ms(sp_g[sl, 0], pred_gyro[sl, 0], sample_hz)
    pred_lag_pitch = estimate_phase_lag_ms(sp_g[sl, 1], pred_gyro[sl, 1], sample_hz)
    real_lag_ms = 0.5 * (real_lag_roll + real_lag_pitch)
    twin_dyn_lag_ms = 0.5 * (pred_lag_roll + pred_lag_pitch)
    reported_lag_ms = float(np.mean(pred_lag[sl]))
    lag_signed_err_ms = twin_dyn_lag_ms - real_lag_ms
    phase_lag_err_ms = abs(lag_signed_err_ms)

    # Layer 1b: Spectral propwash/resonance PSD gap & signed power bias (dB)
    psd_gap_db, psd_signed_bias_db = spectral_psd_stats_db(real_g[sl], pred_gyro[sl], sample_hz)

    # Layer 3 diagnostic (unweighted): 1-step-ahead causal execution jitter MAE (us)
    real_jitter_w1 = float(np.mean(jitter_us[sl]))
    pred_exec_mean = float(np.mean(pred_exec[sl]))
    exec_w1_err_us = float(np.mean(np.abs(pred_exec[sl] - np.clip(jitter_us[sl], 0.0, 2000.0))))

    # Pure Free-Running Waveform Reality Fidelity Score in [0, 1] (ZERO scalar self-report / ZERO passthrough):
    # - 55% Physical 3-axis open-rollout tracking fidelity (exp(-nrmse / 0.55))
    # - 25% High-frequency spectral PSD fidelity (exp(-psd_gap_db / 18.0))
    # - 20% Dynamic waveform command-to-gyro phase-lag fidelity (exp(-phase_lag_err_ms / 8.0))
    s_phys = math.exp(-nrmse / 0.55)
    s_spec = math.exp(-psd_gap_db / 18.0)
    s_cyber = math.exp(-phase_lag_err_ms / 8.0)
    s_exec_diag = math.exp(-exec_w1_err_us / (real_jitter_w1 + 10.0))
    reality_score = 0.55 * s_phys + 0.25 * s_spec + 0.20 * s_cyber

    return {
        "ticks": n,
        "sample_hz": round(sample_hz, 1),
        "signal_rms_dps": round(signal_rms, 2),
        "rmse_3axis_dps": round(rmse_3axis, 3),
        "rmse_roll_dps": round(rmse_roll, 3),
        "rmse_pitch_dps": round(rmse_pitch, 3),
        "rmse_yaw_dps": round(rmse_yaw, 3),
        "nrmse": round(nrmse, 4),
        "psd_gap_db": round(psd_gap_db, 3),
        "psd_signed_bias_db": round(psd_signed_bias_db, 3),
        "real_phase_lag_ms": round(real_lag_ms, 3),
        "twin_dyn_lag_ms": round(twin_dyn_lag_ms, 3),
        "lag_signed_err_ms": round(lag_signed_err_ms, 3),
        "reported_lag_ms": round(reported_lag_ms, 3),
        "phase_lag_err_ms": round(phase_lag_err_ms, 3),
        "real_jitter_w1_us": round(real_jitter_w1, 3),
        "pred_exec_mean_us": round(pred_exec_mean, 3),
        "exec_w1_err_us": round(exec_w1_err_us, 3),
        "s_phys": round(s_phys, 4),
        "s_spec": round(s_spec, 4),
        "s_cyber": round(s_cyber, 4),
        "s_exec_diag": round(s_exec_diag, 4),
        "reality_score": round(reality_score, 4),
        "trace_hash": f"0x{trace_hash:016x}",
    }
