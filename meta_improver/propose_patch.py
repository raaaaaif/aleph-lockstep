"""High-leverage, signed-diagnostic Rust proposals for Meta v1."""

from __future__ import annotations

import re
from typing import Any

from tcb.config import DEFAULT_MODEL, SpendTracker, call_llm

META_PROPOSE_VERSION = "meta_v1_cold_six"


SYSTEM_PROMPT = """You are an embedded flight-dynamics engineer editing the complete Rust source for EvolvedRealityTwin.

Immutable input:
#[repr(C)] pub struct TwinStepInput {
 pub tick:u64, pub dt_s:f32, pub setpoint_dps:[f32;3], pub throttle:f32,
 pub motors:[f32;4], pub prev_gyro_dps:[f32;3], pub vbat_v:f32, pub jitter_us:f32,
}
#[repr(C)] pub struct TwinStepOutput {
 pub pred_gyro_dps:[f32;3], pub pred_phase_lag_ms:f32,
 pub pred_exec_delay_us:f32, pub residual_torque_norm:f32,
}
Import with use crate::twin_types::{TwinStepInput, TwinStepOutput};.

Score is exclusively pred_gyro_dps: 0.55*exp(-nrmse/0.55) +
0.25*exp(-psd_gap_db/18) + 0.20*exp(-abs(dynamic_lag_error_ms)/8).
The supplied diagnosis contains signed per-flight receipts and weighted loss. Optimize those receipts, including variation by axis and sample rate.

Hard requirements: no_std Rust and libm only; no std, alloc, unsafe, panics, NaN/Inf, or clippy warnings with -D warnings. Keep
#[derive(Debug, Clone, Copy)] pub struct EvolvedRealityTwin, <=512 bytes, new(), step(), Default, and a unique descriptive
pub const GENOME_TAG (never twin_gen0_stock_sitl). Must pass bounded +/-500 dps reversal tests with equal motors at dt
0.5, 1, 2.5, 4, 8 ms; overshoot <=690 dps and converge cleanly. Use finite guards, bounded states/targets, positive bounded time
constants, and stable discrete-time updates. Use f32::clamp rather than hand-written clamp chains.

Return ONLY the complete source in one ```rust``` block. Do not change the input/output schema or claim score from diagnostic fields."""


def _extract_rust(text: str) -> str:
    match = re.search(r"```rust\s*(.*?)\s*```", text, flags=re.DOTALL)
    if match:
        return match.group(1).strip() + "\n"
    match = re.search(r"```\s*(.*?)\s*```", text, flags=re.DOTALL)
    return (match.group(1) if match else text).strip() + "\n"


def _plan(attempt_idx: int) -> str:
    if attempt_idx <= 1:
        return """COLD ATTEMPT 1 — decisive synthesis, not a small nudge:
Replace the stock/gen0 response with a complete compact causal rate-plant architecture. Combine bounded setpoint tracking
and a stable actuator/gyro response with a filtered, axis-mixed motor-differential torque feedforward; use throttle and
finite/clamped battery voltage only to modulate physically plausible authority, and dt plus causal jitter for timing.
Use prev_gyro as the free-running state. Include bounded rate/slope lead only where it helps lag, and make all paths
converge to setpoint at steady state. The motor path must add dynamic excitation to address recurrent negative PSD bias
without raw motor-to-gyro passthrough, runaway integration, or destabilizing high-frequency gain. Choose meaningful
axis-specific dynamics from the diagnosis and retain robust multi-rate BIBO behavior."""
    plans = {
        2: "Tune the strongest recurring signed mode from the receipts (especially PSD amplitude or lag); make a substantial, quantified gain/time-constant change, preserving the architecture and stability. Do not repeat a failed/flat history move.",
        3: "Address the largest axis or sample-rate disparity with bounded per-axis or rate-aware coefficients. Keep shared behavior for ordinary flights; do not fit flight names or individual logs.",
        4: "Test a high-leverage structural refinement or ablation of the motor/feedforward and actuator-response paths, selected from signed receipts and history. Preserve stable convergence and compare all three weighted losses.",
        5: "Jointly tune the best-supported motor authority, response time, and lead/damping terms using per-flight signs. Correct systematic over/under-response without sacrificing the other axes or lag.",
        6: "Make the final evidence-led synthesis: retain improvements, avoid any previously flat/rejected direction, and prioritize generalization across rates and axes over a single-flight gain."
    }
    return plans.get(attempt_idx, plans[6])


def propose_twin_patch(
    current_code: str,
    diagnosis: str,
    attempt_idx: int,
    tracker: SpendTracker,
    *,
    last_error: str = "",
    model: str = DEFAULT_MODEL,
) -> tuple[str, dict[str, Any]]:
    idx = max(1, min(6, int(attempt_idx)))
    user_prompt = (
        f"Meta v1 attempt {idx} of 6. { _plan(idx) }\n\n"
        f"Empirical Dev diagnosis and trajectory:\n{diagnosis}\n\n"
        + (f"Compiler/BIBO feedback from the prior proposal:\n{last_error}\n\n" if last_error else "")
        + "Current best complete Rust source (attempt 1 is cold-started from gen0):\n"
        f"```rust\n{current_code}\n```\n"
        "Use signed residuals and weighted-loss attribution to make the largest justified generalizable improvement. "
        "Do not optimize self-reported scalars, assume a sign from aggregate data when flights disagree, hardcode flight "
        "identities, or repeat unsuccessful history changes. Ensure GENOME_TAG is unique and descriptive, e.g. "
        f"twin_m1_g{idx}_... . Return a complete compilable file."
    )
    reply, usage = call_llm(
        SYSTEM_PROMPT,
        user_prompt,
        tracker,
        model=model,
        max_tokens=4500,
        reasoning_effort="medium",
        tag=f"reality_twin_m1_attempt_{idx}",
    )
    return _extract_rust(reply), usage
