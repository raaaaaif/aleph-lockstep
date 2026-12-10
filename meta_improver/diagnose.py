"""Empirical, signed-residual diagnosis for the cold-start Reality Twin search."""

from __future__ import annotations

import math
from typing import Any

META_DIAGNOSE_VERSION = "meta_v1_signed_waveform"


def _num(obj: dict[str, Any], *keys: str, default: float = 0.0) -> float:
    for key in keys:
        try:
            value = float(obj[key])
            if math.isfinite(value):
                return value
        except (KeyError, TypeError, ValueError):
            pass
    return default


def _flights(report: dict[str, Any]) -> list[tuple[str, dict[str, Any]]]:
    raw = report.get("flights") or {}
    if isinstance(raw, dict):
        return [(str(k), v) for k, v in raw.items() if isinstance(v, dict)]
    if isinstance(raw, list):
        return [
            (str(v.get("name", v.get("flight", i))), v)
            for i, v in enumerate(raw)
            if isinstance(v, dict)
        ]
    return []


def _axes(flight: dict[str, Any]) -> tuple[float, float, float]:
    values = flight.get("rmse_roll_pitch_yaw")
    if isinstance(values, (list, tuple)) and len(values) >= 3:
        try:
            return tuple(float(x) for x in values[:3])  # type: ignore[return-value]
        except (TypeError, ValueError):
            pass
    return (
        _num(flight, "rmse_roll_dps"),
        _num(flight, "rmse_pitch_dps"),
        _num(flight, "rmse_yaw_dps"),
    )


def diagnose_dev_failures(
    current_report: dict[str, Any],
    history: list[dict[str, Any]],
) -> str:
    """Summarize weighted loss, signed modes, axis/rate variation, and search outcomes."""
    lines = [
        f"Diagnosis version: {META_DIAGNOSE_VERSION}",
        "Objective uses free-running pred_gyro_dps only; prioritize weighted Dev loss, not diagnostic scalars.",
        f"Report mean score={_num(current_report, 'mean_reality_score'):.4f}; "
        f"RMSE={_num(current_report, 'mean_rmse_3axis_dps'):.2f} dps; "
        f"PSD gap={_num(current_report, 'mean_psd_gap_db'):.2f} dB; "
        f"lag error={_num(current_report, 'mean_phase_lag_err_ms'):.2f} ms.",
    ]
    flights = _flights(current_report)
    if flights:
        total = [0.0, 0.0, 0.0]
        axes = [0.0, 0.0, 0.0]
        signed_psd: list[float] = []
        signed_lag: list[float] = []
        lines.append("Per-flight receipts: name | Hz | score | weighted losses phys/spec/cyber | roll,pitch,yaw RMSE | PSD bias | lag twin-real")
        rows = []
        for name, f in flights:
            sp = _num(f, "s_phys")
            ss = _num(f, "s_spec")
            sc = _num(f, "s_cyber")
            losses = [0.55 * (1.0 - sp), 0.25 * (1.0 - ss), 0.20 * (1.0 - sc)]
            total = [a + b for a, b in zip(total, losses)]
            r, p, y = _axes(f)
            axes = [a + b for a, b in zip(axes, (r, p, y))]
            bias = _num(f, "psd_signed_bias_db")
            lag = _num(f, "lag_signed_err_ms", default=(
                _num(f, "twin_dyn_lag_ms") - _num(f, "real_phase_lag_ms")
            ))
            signed_psd.append(bias)
            signed_lag.append(lag)
            rows.append(
                (name, _num(f, "sample_hz"), _num(f, "reality_score"),
                 losses, (r, p, y), bias, lag)
            )
        n = len(flights)
        avg = [x / n for x in total]
        ax = [x / n for x in axes]
        lines.append(
            f"Mean weighted losses: phys={avg[0]:.4f}, spec={avg[1]:.4f}, "
            f"cyber={avg[2]:.4f}; mean axis RMSE roll/pitch/yaw={ax[0]:.2f}/{ax[1]:.2f}/{ax[2]:.2f} dps."
        )
        lines.append(
            f"Signed means: PSD bias pred-real={sum(signed_psd)/n:+.2f} dB "
            f"({'under-powered' if sum(signed_psd) < 0 else 'over-powered'} if mean sign persists); "
            f"dynamic lag twin-real={sum(signed_lag)/n:+.2f} ms "
            f"({'too fast' if sum(signed_lag) < 0 else 'too slow'} if mean sign persists)."
        )
        for name, hz, score, loss, rmses, bias, lag in rows:
            lines.append(
                f"  {name}: {hz:.1f}Hz score={score:.4f} L={loss[0]:.3f}/{loss[1]:.3f}/{loss[2]:.3f} "
                f"axis={rmses[0]:.2f}/{rmses[1]:.2f}/{rmses[2]:.2f} "
                f"PSD={bias:+.2f}dB lag={lag:+.2f}ms"
            )
        lines.append(
            "Interpret signs per flight, not just the mean: prioritize modes that recur and carry weighted loss; "
            "compare rate/axis outliers before changing shared gains."
        )
    if history:
        lines.append("Previous K-search trajectory (do not repeat flat or rejected moves):")
        for item in history[-6:]:
            tag = item.get("tag", "?")
            if not item.get("compiled", False) or item.get("bibo_rejected", False):
                lines.append(f"  {tag}: REJECTED {str(item.get('error', ''))[:120]}")
            else:
                lines.append(
                    f"  {tag}: score={_num(item, 'mean_reality_score'):.4f} "
                    f"delta={_num(item, 'delta_score'):+.4f} "
                    f"RMSE={_num(item, 'mean_rmse_3axis_dps'):.2f} "
                    f"PSD={_num(item, 'mean_psd_gap_db'):.2f}dB "
                    f"lag={_num(item, 'mean_phase_lag_err_ms'):.2f}ms "
                    f"accepted={item.get('accepted', False)}"
                )
    lines.append(
        "Structural opportunity: use causal motor differentials as bounded torque/excitation evidence, "
        "with throttle/vbat for gain and dt/jitter for timing; retain setpoint tracking and prev-gyro feedback. "
        "These inputs must shape a stable plant response, never become waveform passthroughs."
    )
    return "\n".join(lines)
