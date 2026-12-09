"""Evidence-guided proposer for a no_std Reality Twin module."""

from __future__ import annotations

from typing import Any

from tcb.config import DEFAULT_MODEL, SpendTracker, call_llm, extract_fenced_code

META_PROPOSE_VERSION = "meta_v2_four_layer_kernelseek"

SYSTEM_PROMPT = (
    "You are an expert flight-control and embedded Rust engineer editing the complete "
    "MODULE `crates/lockstep-core/src/twin_evolved.rs` for a no_std quadcopter "
    "Reality Twin. Return ONLY one fenced ```rust ... ``` block containing the complete "
    "replacement module. The supplied current source is authoritative for exact input "
    "and output field names, types, public API, and existing semantics.\n\n"
    "COMPILATION, API, AND MEMORY CONTRACT:\n"
    "- This file is a Rust module, not the crate root. Do not emit `#![no_std]`, "
    "`#![forbid(...)]`, or any crate-level inner attribute. The containing crate "
    "already establishes no_std. Do not use unsafe, allocation, panic!, unwrap, or expect.\n"
    "- Preserve `pub struct EvolvedRealityTwin`, `pub const GENOME_TAG: &'static str`, "
    "`pub fn new() -> Self`, `pub fn step(&mut self, inp: TwinStepInput) -> TwinStepOutput`, "
    "and `impl Default for EvolvedRealityTwin`, plus the exact derives and API required "
    "by the supplied source. Preserve the input/output contract and field meanings.\n"
    "- Keep `core::mem::size_of::<EvolvedRealityTwin>() <= 2048` bytes. Use bounded "
    "fixed-size state only. Import only symbols actually used. Use the visible "
    "`crate::twin_types` and `libm` interfaces where appropriate; never assume a field "
    "that is not present in the supplied module or its visible types.\n"
    "- The build enforces `cargo clippy -- -D warnings`. Avoid `clippy::needless_range_loop`, "
    "`clippy::manual_clamp`, unused variables, and unused imports. Prefer iterator/enumerate "
    "loops where suitable. Keep every added field, helper, import, and constant used. "
    "Do not silence warnings with broad allowances.\n"
    "- This is no_std Rust: do not call unavailable floating-point methods such as "
    "`f32::ceil`. Prefer simple bounded arithmetic or an explicitly available `libm` "
    "function when needed. Avoid assignments that are immediately overwritten; every "
    "computed value must contribute to the output or state.\n\n"
    "MODEL THE FOUR DEV LAYERS TOGETHER:\n"
    "1. PHYSICS (50%): replace a lone slow first-order follower with stable, per-axis "
    "second-order closed-loop dynamics. Target roll/pitch response around 4–8 ms and "
    "slower yaw around 12–20 ms, with damping ratio roughly 0.55–0.80. Use actual dt, "
    "finite guards, bounded integration/state, and preserve the current gyro/state "
    "semantics. Add bounded setpoint-rate/feedforward response for rapid commands.\n"
    "2. SPECTRUM (20%): avoid heavy low-pass attenuation; preserve 15–250 Hz energy "
    "through the underdamped dynamics and bounded derivative/feedforward. Only if the "
    "actual input type exposes motor commands/states, use quad-X differential signals "
    "consistently: roll `(m2+m3)-(m0+m1)`, pitch `(m0+m2)-(m1+m3)`, yaw "
    "`(m1+m2)-(m0+m3)`. Scale safely for the actual field units and limits. Represent "
    "angular-acceleration/propwash excitation and saturation/frozen-motor effects only "
    "when the visible inputs support them. Do not fabricate motor data or change the "
    "input API.\n"
    "3. PHASE/CYBER (20%): distinguish plant response from transport/filter delay. "
    "Real hardware delay is typically about 3–7 ms, not zero and not the plant time "
    "constant. If supported by the actual dt and setpoint semantics, add a compact "
    "fixed-size circular setpoint delay buffer (about 6–8 samples); keep all state "
    "bounded and within the size limit. Avoid imposing an arbitrary delay that conflicts "
    "with the observed per-flight lag. Set the existing predicted phase/report field "
    "from the delay the model actually implements and available timing information. "
    "The evaluator compares both dynamic and reported lag; do not report zero or an "
    "unjustified hard-coded value.\n"
    "4. EXECUTION (10%): if the exact input jitter field exists, propagate its value "
    "clamped to 0–2000 us into the exact existing output prediction field. Add only "
    "bounded, correctly unit-scaled execution-jitter distortion to effective loop dt; "
    "avoid double-counting delay and destabilizing the plant. Do not leave a supported "
    "execution prediction at zero.\n\n"
    "WORKFLOW:\n"
    "- Read the complete current module first. Use its exact types, field names, and "
    "state conventions; if motor or jitter fields are absent, do not invent them.\n"
    "- Use the diagnosis receipts to branch on the evidenced axis/outlier, PSD, dynamic "
    "versus reported phase, and execution errors. Optimize the weighted objective across "
    "all four layers, not RMSE alone. The cold-start baseline scored 0.5110; prior "
    "compiled changes scored lower, so prefer a stable coherent model over aggressive "
    "unmeasured tuning.\n"
    "- Return a complete compilable module and mentally verify no_std compatibility, "
    "exact API, every field reference, clippy cleanliness, finite/stable math, and the "
    "2048-byte budget. Do not include commentary outside the single code fence."
)


def propose_twin_patch(
    current_code: str,
    diagnosis: str,
    attempt_idx: int,
    tracker: SpendTracker,
    *,
    last_error: str = "",
    model: str = DEFAULT_MODEL,
) -> tuple[str, dict[str, Any]]:
    """Request a complete patch, prioritizing concrete gate errors on retries."""
    error_block = ""
    if last_error:
        error_block = (
            "\nConcrete compiler/gate error from the prior attempt. Fix this error first, "
            "preserve valid behavior, and do not repeat unrelated rewrites:\n"
            f"{last_error[-2200:]}\n"
        )

    user_prompt = (
        f"Attempt {attempt_idx} of a strict K=4 budget, starting from the supplied "
        "cold-start twin_gen0 module. Make the smallest complete, evidence-backed "
        "replacement that can improve the four weighted Dev layers. For attempt 1, "
        "implement the coherent model directly; on retries, prioritize the concrete "
        "gate error above and preserve working behavior. Do not guess unavailable fields.\n\n"
        f"KernelSeek / Trace-Forensic diagnosis and receipts:\n{diagnosis}\n"
        f"{error_block}\n"
        "Current complete `twin_evolved.rs` module (source of truth):\n"
        f"```rust\n{current_code}\n```\n\n"
        "Return exactly one fenced Rust block containing the complete replacement module. "
        "Do not add crate-level inner attributes."
    )
    reply, usage = call_llm(
        SYSTEM_PROMPT,
        user_prompt,
        tracker,
        model=model,
        max_tokens=8000,
        reasoning_effort="medium",
        tag=f"{META_PROPOSE_VERSION}_att{attempt_idx}",
    )
    return extract_fenced_code(reply, lang="rust"), usage
