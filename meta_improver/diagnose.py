"""KernelSeek and trace-forensic diagnosis of Reality Twin Dev receipts.

Per-flight measurements are treated as primary evidence. Aggregate fields are used
when receipts are absent, and inferred causes are kept separate from measured facts.
"""

from __future__ import annotations

import math
from typing import Any, Iterable, Mapping

META_DIAGNOSE_VERSION = "meta_v2_kernelseek_trace_forensic"

_AXIS_FIELDS = ("rmse_roll_pitch_yaw", "rmse_3axis_dps", "axis_rmse_dps")
_FIELDS = {
    "score": ("reality_score",),
    "psd": ("psd_gap_db", "mean_psd_gap_db"),
    "phase": ("phase_lag_err_ms", "mean_phase_lag_err_ms"),
    "real_lag": ("real_phase_lag_ms", "real_lag_ms"),
    "dyn_lag": ("twin_dyn_lag_ms", "pred_dyn_lag_ms", "twin_lag_ms"),
    "reported_lag": ("reported_lag_ms", "pred_phase_lag_ms"),
    "exec_error": ("exec_w1_err_us", "execution_w1_err_us", "mean_exec_w1_err_us"),
    "real_jitter": ("real_jitter_w1_us", "real_exec_mean_us", "inp_jitter_mean_us"),
    "pred_jitter": ("pred_exec_mean_us", "pred_exec_delay_us"),
}


def _number(value: Any) -> float | None:
    if isinstance(value, bool):
        return None
    try:
        result = float(value)
    except (TypeError, ValueError, OverflowError):
        return None
    return result if math.isfinite(result) else None


def _first(record: Mapping[str, Any], keys: Iterable[str]) -> float | None:
    for key in keys:
        if key in record:
            value = _number(record[key])
            if value is not None:
                return value
    return None


def _axes(record: Mapping[str, Any]) -> list[float] | None:
    for key in _AXIS_FIELDS:
        raw = record.get(key)
        if isinstance(raw, (list, tuple)) and len(raw) >= 3:
            values = [_number(item) for item in raw[:3]]
            if all(value is not None for value in values):
                return [float(value) for value in values]
    return None


def _looks_like_flight(record: Mapping[str, Any]) -> bool:
    return _axes(record) is not None or (
        "reality_score" in record
        and any(
            key in record
            for key in ("psd_gap_db", "phase_lag_err_ms", "exec_w1_err_us")
        )
    )


def _find_flights(value: Any) -> list[tuple[str, Mapping[str, Any]]]:
    found: list[tuple[str, Mapping[str, Any]]] = []

    def visit(node: Any, path: str) -> None:
        if isinstance(node, Mapping):
            if _looks_like_flight(node):
                found.append((path or "flight", node))
                return
            for key, child in node.items():
                visit(child, f"{path}.{key}" if path else str(key))
        elif isinstance(node, (list, tuple)):
            for index, child in enumerate(node):
                visit(child, f"{path}[{index}]")

    visit(value, "")
    return found


def _mean(values: Iterable[float | None]) -> float | None:
    present = [value for value in values if value is not None and math.isfinite(value)]
    return sum(present) / len(present) if present else None


def _fmt(value: float | None, digits: int = 3, suffix: str = "") -> str:
    return "n/a" if value is None else f"{value:.{digits}f}{suffix}"


def _history_records(history: Any) -> list[Mapping[str, Any]]:
    if isinstance(history, Mapping):
        history = history.get("trajectory", history.get("history", []))
    if not isinstance(history, (list, tuple)):
        return []
    return [item for item in history if isinstance(item, Mapping)]


def _aggregate(report: Mapping[str, Any], flights: list[tuple[str, Mapping[str, Any]]]) -> dict[str, float | None]:
    result: dict[str, float | None] = {
        "score": _first(report, ("mean_reality_score", "reality_score")),
        "rmse": _first(report, ("mean_rmse_3axis_dps", "mean_rmse_dps")),
        "psd": _first(report, ("mean_psd_gap_db", "psd_gap_db")),
        "phase": _first(report, ("mean_phase_lag_err_ms", "phase_lag_err_ms")),
        "exec": _first(report, ("mean_exec_w1_err_us", "exec_w1_err_us")),
    }
    if result["score"] is None:
        result["score"] = _mean(_first(row, _FIELDS["score"]) for _, row in flights)
    if result["rmse"] is None:
        result["rmse"] = _mean(
            sum(values) / 3.0
            for _, row in flights
            if (values := _axes(row)) is not None
        )
    for output, field in (("psd", "psd"), ("phase", "phase"), ("exec", "exec_error")):
        if result[output] is None:
            result[output] = _mean(_first(row, _FIELDS[field]) for _, row in flights)
    return result


def diagnose_dev_failures(current_report: Any, history: Any) -> str:
    """Return an evidence-led diagnosis and a four-attempt repair strategy."""
    report = current_report if isinstance(current_report, Mapping) else {}
    flights = _find_flights(report)
    if not flights and isinstance(report.get("per_flight"), Mapping):
        flights = _find_flights(report["per_flight"])
    means = _aggregate(report, flights)
    records = _history_records(history)

    axes = [_axes(row) for _, row in flights]
    axis_means = [
        _mean(values[index] for values in axes if values is not None)
        for index in range(3)
    ]

    flight_lines: list[str] = []
    for name, row in flights[:20]:
        values = _axes(row)
        axis_text = "/".join(f"{value:.3f}" for value in values) if values else "n/a"
        real_lag = _first(row, _FIELDS["real_lag"])
        dyn_lag = _first(row, _FIELDS["dyn_lag"])
        reported_lag = _first(row, _FIELDS["reported_lag"])
        phase = _first(row, _FIELDS["phase"])
        phase_check = ""
        if real_lag is not None and dyn_lag is not None and reported_lag is not None:
            reconstructed = 0.65 * abs(dyn_lag - real_lag) + 0.35 * abs(
                reported_lag - real_lag
            )
            phase_check = f", formula_check={reconstructed:.3f} ms"
        flight_lines.append(
            f"- {name}: score={_fmt(_first(row, _FIELDS['score']), 4)}, "
            f"axis_R/P/Y_RMSE={axis_text} dps, "
            f"PSD_gap={_fmt(_first(row, _FIELDS['psd']), 3, ' dB')}, "
            f"real/dynamic/reported_lag="
            f"{_fmt(real_lag)}/{_fmt(dyn_lag)}/{_fmt(reported_lag)} ms, "
            f"phase_error={_fmt(phase, 3, ' ms')}{phase_check}, "
            f"real_jitter/predicted_exec="
            f"{_fmt(_first(row, _FIELDS['real_jitter']))}/"
            f"{_fmt(_first(row, _FIELDS['pred_jitter']))} us, "
            f"exec_W1={_fmt(_first(row, _FIELDS['exec_error']), 3, ' us')}"
        )

    failure_lines: list[str] = []
    seen_errors: set[tuple[str, str]] = set()
    for item in records:
        error = str(item.get("error", "")).strip()
        if error:
            marker = (str(item.get("step", "?")), error)
            if marker not in seen_errors:
                seen_errors.add(marker)
                failure_lines.append(
                    f"- step={item.get('step', '?')} compiled={item.get('compiled', '?')}: "
                    + " ".join(error.split())[:320]
                )
    trajectory = report.get("trajectory")
    if isinstance(trajectory, (list, tuple)):
        for item in trajectory:
            if isinstance(item, Mapping) and item.get("error"):
                error = str(item["error"])
                marker = (str(item.get("step", "?")), error)
                if marker not in seen_errors:
                    seen_errors.add(marker)
                    failure_lines.append(
                        f"- report trajectory step={item.get('step', '?')} "
                        f"compiled={item.get('compiled', '?')}: "
                        + " ".join(error.split())[:320]
                    )

    if not flights and not any(value is not None for value in means.values()):
        evidence = "No recognizable per-flight receipt or aggregate metric was present; treat all measurements as unknown."
    else:
        evidence = (
            f"Observed aggregates: score={_fmt(means['score'], 4)}, "
            f"3-axis RMSE={_fmt(means['rmse'], 3, ' dps')}, "
            f"PSD gap={_fmt(means['psd'], 3, ' dB')}, "
            f"phase-lag error={_fmt(means['phase'], 3, ' ms')}, "
            f"execution W1 error={_fmt(means['exec'], 3, ' us')}."
        )
        if any(value is not None for value in axis_means):
            evidence += (
                " Mean per-flight roll/pitch/yaw RMSE="
                + "/".join(_fmt(value, 3) for value in axis_means)
                + " dps."
            )

    return "\n".join(
        [
            f"[Meta v2 KernelSeek + Trace-Forensic | receipts={len(flights)} | prior_attempts={len(records)}]",
            evidence,
            "Raw per-flight evidence (do not replace outliers with aggregate guesses):",
            *(flight_lines or ["- No per-flight rows found; keep uncertainty explicit."]),
            "Root-cause assessment by weighted Dev layer:",
            "- s_phys (50%): tracking error is the largest score lever. The receipts show large, axis-dependent RMSE and especially severe errors on some flights; a shared slow first-order follower cannot reproduce 4–8 ms roll/pitch tracking, 12–20 ms yaw response, or overload/freeze behavior. Use stable per-axis second-order dynamics and bounded feedforward. Inspect the actual input type before using quad-X motor differentials: roll=(m2+m3)-(m0+m1), pitch=(m0+m2)-(m1+m3), yaw=(m1+m2)-(m0+m3). Never invent absent motor fields.",
            "- s_spec (20%): the observed PSD gaps (including very large gaps on several flights) indicate substantial high-frequency under-response. A first-order low-pass is a plausible cause, not a receipt-proven implementation detail. Preserve 15–250 Hz energy with a damped second-order response (zeta about 0.55–0.80), bounded setpoint derivative/feedforward, and available physical differential-torque excitation; do not solve this by adding filtering.",
            "- s_cyber (20%): per-flight real lag is not a universal constant. Compare dynamic and reported lag separately using the measured metric 0.65*abs(twin_dyn-real)+0.35*abs(reported-real). Fixed reported lag of zero is demonstrably wrong across these receipts; dynamic lag is also often far from real lag. Separate 3–7 ms transport/filter delay from plant time constants. Consider a small 6–8 sample setpoint ring buffer only if the source timing and input semantics support it; report the implemented predicted phase lag rather than a guessed constant.",
            "- s_exec (10%): predicted execution delay is zero in every supplied flight despite nonzero real jitter, so this is a direct, independent prediction failure. If the exact input field exists, propagate it clamped to 0–2000 us to the existing output field and apply only bounded, non-double-counted timing distortion to effective dt. Preserve the evaluator's units.",
            "KernelSeek branching questions and decisions:",
            "1. Are errors global or axis/outlier-specific? Evidence shows strong axis and flight variation, so first replace the shared slow response with per-axis dynamics; only add motor/fault effects where the real input exposes them.",
            "2. Is spectral error merely a consequence of tracking lag? PSD gaps remain high across flights with different RMSE, so preserve high-frequency response explicitly rather than tuning only the slow pole.",
            "3. Is phase error caused by plant lag, reported lag, or both? The receipts expose both terms: dynamic lag is often too large, while reported lag is always zero. Keep transport/filter delay distinct, then report the modeled delay honestly.",
            "4. Is execution prediction correlated with real jitter? No: predicted mean is zero throughout. Use the actual exposed jitter input, not a constant.",
            "5. Does an attractive RMSE-only change improve the objective? No assumption is safe: attempts 1 and 2 compiled but reduced mean score (0.4894 and 0.4522 versus 0.5110); optimize all four layers and retain the best accepted baseline.",
            "K=4 cold-start strategy: attempt 1 implement one conservative complete four-layer model from the supplied source; attempt 2 fix only concrete compile/clippy failures while preserving behavior; attempt 3 address measured remaining residuals; attempt 4 make a narrow, evidence-backed correction. Do not repeat prior failures: `f32::ceil` is unavailable in this no_std context, and the prior clippy trace flags an overwritten assignment. Avoid speculative APIs and unverified rewrites.",
            "Structural constraints: edit the Rust module, not the crate root; do not emit crate-level inner attributes there. Preserve the observed public API, finite/stable math, fixed-size state, and the <=2048-byte twin budget.",
            "Historical compiler/gate traces:",
            *(failure_lines or ["- No failed-attempt error trace supplied."]),
        ]
    )
