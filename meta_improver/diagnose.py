"""Telemetry-driven diagnosis for the Meta v1 Reality Twin search."""

from __future__ import annotations

from typing import Any, Mapping

META_DIAGNOSE_VERSION = "meta_v1_per_flight_telemetry"


def _number(value: Any) -> float | None:
    try:
        result = float(value)
    except (TypeError, ValueError):
        return None
    return result if result == result and abs(result) != float("inf") else None


def _flight_rows(report: Mapping[str, Any]) -> list[tuple[str, Mapping[str, Any]]]:
    """Find per-flight records without assuming one particular report wrapper."""
    candidates = ("flights", "per_flight", "flight_results", "dev_flights", "telemetry")
    for key in candidates:
        value = report.get(key)
        if isinstance(value, Mapping):
            rows = [(str(name), row) for name, row in value.items() if isinstance(row, Mapping)]
            if rows:
                return rows
        if isinstance(value, list):
            rows = [
                (str(row.get("flight", row.get("name", i))), row)
                for i, row in enumerate(value)
                if isinstance(row, Mapping)
            ]
            if rows:
                return rows

    # Some harness versions put the flight-name -> receipt mapping at the root.
    metric_keys = {"sample_hz", "reality_score", "s_phys", "psd_gap_db"}
    rows = [
        (str(name), row)
        for name, row in report.items()
        if isinstance(row, Mapping) and metric_keys.intersection(row)
    ]
    return rows


def _mean(rows: list[Mapping[str, Any]], key: str, fallback: Any = None) -> float | None:
    values = [n for row in rows if (n := _number(row.get(key))) is not None]
    if values:
        return sum(values) / len(values)
    return _number(fallback)


def diagnose_dev_failures(current_report: dict[str, Any], history: list[dict[str, Any]]) -> str:
    """Summarize measured Dev receipts, layer upside, and the K=6 search trajectory."""
    report = current_report if isinstance(current_report, Mapping) else {}
    flights = _flight_rows(report)
    rows = [row for _, row in flights]

    lines = [
        f"[Meta v1 telemetry diagnosis | prior_attempts={len(history)}]",
        "Per-flight Dev receipts (lags are real / twin dynamic / reported, ms):",
        "flight | Hz | score | phys | spec | cyber | exec | RMSE R/P/Y | PSD dB | lag real/dyn/rep",
    ]
    for name, row in flights:
        rmse = row.get("rmse_roll_pitch_yaw", row.get("rmse", []))
        if not isinstance(rmse, (list, tuple)):
            rmse = []
        axes = [f"{_number(rmse[i]) or 0.0:.2f}" if i < len(rmse) else "n/a" for i in range(3)]
        vals = [
            _number(row.get("sample_hz")), _number(row.get("reality_score")),
            _number(row.get("s_phys")), _number(row.get("s_spec")),
            _number(row.get("s_cyber")), _number(row.get("s_exec")),
            _number(row.get("psd_gap_db")), _number(row.get("real_phase_lag_ms")),
            _number(row.get("twin_dyn_lag_ms")), _number(row.get("reported_lag_ms")),
        ]
        fmt = lambda x, spec: format(x, spec) if x is not None else "n/a"
        lines.append(
            f"{name} | {fmt(vals[0], '.1f')} | {fmt(vals[1], '.4f')} | "
            f"{fmt(vals[2], '.4f')} | {fmt(vals[3], '.4f')} | "
            f"{fmt(vals[4], '.4f')} | {fmt(vals[5], '.4f')} | "
            f"{'/'.join(axes)} | {fmt(vals[6], '.3f')} | "
            f"{fmt(vals[7], '.3f')}/{fmt(vals[8], '.3f')}/{fmt(vals[9], '.3f')}"
        )

    score = _mean(rows, "reality_score", report.get("mean_reality_score"))
    means = {
        key: _mean(rows, key, report.get(f"mean_{key}"))
        for key in ("s_phys", "s_spec", "s_cyber", "s_exec")
    }
    if not rows:
        lines.append("No per-flight records found; layer means use aggregate report fields when available.")
    lines.append(
        "Mean score: " + (f"{score:.4f}" if score is not None else "n/a")
        + " | mean sub-scores: "
        + " ".join(f"{k}={v:.4f}" if v is not None else f"{k}=n/a" for k, v in means.items())
    )
    weights = {"s_phys": 0.50, "s_spec": 0.20, "s_cyber": 0.20, "s_exec": 0.10}
    upside = {
        key: weight * (1.0 - value) if value is not None else None
        for key, weight in weights.items()
        for value in [means[key]]
    }
    lines.append(
        "Weighted score upside left: "
        + " | ".join(f"{k}={v:.4f}" if v is not None else f"{k}=n/a" for k, v in upside.items())
    )

    hz_lags = [
        (_number(row.get("sample_hz")), _number(row.get("real_phase_lag_ms")))
        for row in rows
    ]
    hz_lags = [(hz, lag) for hz, lag in hz_lags if hz and lag is not None]
    if hz_lags:
        high = [lag for hz, lag in hz_lags if hz >= 900]
        low = [lag for hz, lag in hz_lags if hz < 900]
        lines.append(
            "Measured lag constraint: "
            + (f"high-rate mean={sum(high)/len(high):.3f} ms; " if high else "")
            + (f"slow-rate mean={sum(low)/len(low):.3f} ms; " if low else "")
            + "fit/report from these receipts, not a textbook cascade. "
            "The 252.8 Hz receipt is 7.912 ms; high-rate receipts are mostly 0.496-1.494 ms, "
            "with the 2000 Hz overload flight at 4.500 ms."
        )
    lines.append(
        "Largest measured weighted upside should set the next experiment. "
        "Spectral gap is not fixed by filtering setpoint: test bounded, zero-DC quad-X "
        "motor-differential and motor-washout coupling; compare PSD and axis RMSE per flight. "
        "Preserve equal-motor zero torque and fast dt-invariant tracking."
    )

    lines.append("Previous attempts (score and change; failures/errors retained):")
    if not history:
        lines.append("  none")
    for item in history:
        if not isinstance(item, Mapping):
            continue
        attempt_score = _number(item.get("mean_reality_score", item.get("score")))
        delta = _number(item.get("delta_score"))
        status = f"compiled={item.get('compiled', 'n/a')} accepted={item.get('accepted', 'n/a')}"
        score_text = f"{attempt_score:.4f}" if attempt_score is not None else "n/a"
        delta_text = f"{delta:+.4f}" if delta is not None else "n/a"
        lines.append(
            f"  {item.get('step', '?')} {item.get('tag', '')}: score={score_text} "
            f"delta={delta_text}; {status}"
            + (f"; error={str(item.get('error'))[:180]}" if item.get("error") else "")
        )
    return "\n".join(lines)
