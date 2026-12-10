"""Compact, telemetry-guided K=6 proposer for the Meta v1 Reality Twin."""

from __future__ import annotations

from typing import Any

from tcb.config import DEFAULT_MODEL, SpendTracker, call_llm, extract_fenced_code

META_PROPOSE_VERSION = "meta_v1_telemetry_hillclimb"

TWIN_API_SCHEMA = """
// Immutable Ring-0 TCB interface in `crate::twin_types`:
#[repr(C)]
pub struct TwinStepInput {
    pub tick: u64,
    pub dt_s: f32,               // sample period in seconds (varies 0.000125..0.008 s across real flights)
    pub setpoint_dps: [f32; 3],  // commanded body angular rate [roll, pitch, yaw] in deg/s
    pub throttle: f32,           // normalized throttle [0.0, 1.0]
    pub motors: [f32; 4],        // normalized Betaflight quad-X motors [m0, m1, m2, m3] in [0.0, 1.0]
    pub prev_gyro_dps: [f32; 3], // free-running previous predicted gyro [roll, pitch, yaw] in deg/s
    pub vbat_v: f32,             // battery voltage proxy (V)
    pub jitter_us: f32,          // measured loop-period timing jitter excess (microseconds)
}

#[repr(C)]
pub struct TwinStepOutput {
    pub pred_gyro_dps: [f32; 3],    // predicted body angular rate [roll, pitch, yaw] in deg/s
    pub pred_phase_lag_ms: f32,     // predicted effective actuator + transport phase lag (ms)
    pub pred_exec_delay_us: f32,    // predicted loop-period execution jitter contribution (us)
    pub residual_torque_norm: f32,  // predicted aerodynamic/propwash torque residual norm
}
"""

SYSTEM_PROMPT = (
    "You are improving crates/lockstep-core/src/twin_evolved.rs, a free-running Rust "
    "quadcopter Reality Twin. Return one complete replacement module in a single fenced rust block.\n"
    "Constraints: this is a submodule in a #![no_std], #![forbid(unsafe_code)] crate. "
    "Use libm for float math; no allocation, panic, unwrap, unsafe, or new dependencies. "
    "Preserve EvolvedRealityTwin, GENOME_TAG, new(), step(&mut self, inp: TwinStepInput) -> TwinStepOutput, "
    "and Default; keep state <=2048 bytes. Pass clippy -D warnings and multi-rate BIBO step reversals "
    "at dt=0.5, 1.0, 2.5, 4.0, 8.0 ms.\n"
    "Design: clean fast closed-loop rate response using bounded inputs and exact exponential "
    "alpha=1-libm::expf(-dt/tau), or an unconditionally stable implicit update. Never explicit-Euler "
    "integrate rates, differentiate raw setpoints by dt, or stack slow transport/filter stages. "
    "Equal motors [0.5;4] must produce identically zero steady torque; reversals must settle without "
    "overshoot (the synthetic 500 deg/s step must stay <=690 deg/s). Bound states and outputs.\n"
    "Use the measured quad-X motor cues, with polarity checked: roll=(m2+m3)-(m0+m1), "
    "pitch=(m0+m2)-(m1+m3), yaw=(m1+m2)-(m0+m3). Consider moderate direct differential torque "
    "plus a bounded zero-DC washout m_hp=m_diff-lp(m_diff) to inject real motor-driven 15-250 Hz "
    "energy absent from RC-band-limited setpoints. Filter motor inputs with exact dt-aware exponentials; "
    "tune gains/signs from per-flight RMSE and PSD receipts, not assumptions. Equal motors stay zero.\n"
    "Report pred_phase_lag_ms as a finite, dt/pole/jitter-aware physical estimate calibrated to the "
    "provided receipts, not a fixed textbook lag: high-rate 1000-2016 Hz flights mostly measure "
    "0.496-1.494 ms, the 252.8 Hz flight measures 7.912 ms, and the 2000 Hz overload flight measures "
    "4.500 ms. The actual twin dynamic lag is also supplied; do not create multi-stage lag to chase "
    "the reported number. Set pred_exec_delay_us to finite-guarded jitter_us.clamp(0,2000) exactly. "
    "Avoid clippy warnings such as assigned-but-never-read values.\n"
    + TWIN_API_SCHEMA
)

_ATTEMPT_GUIDANCE = {
    1: "Establish the clean fast BIBO-stable baseline: crisp tracking, moderate signed quad-X differential and bounded motor washout, receipt-calibrated lag, exact jitter.",
    2: "Use diagnosis weighted upside to select the largest layer; make one controlled parameter change only. If phys leads, tune per-axis rate poles against RMSE/lag; if spec leads, tune motor direct/washout gains and polarity against PSD plus RMSE.",
    3: "Compare the newest score and per-flight residuals with prior attempts; retain improvements and make one smaller quantitative adjustment to the current largest-upside layer.",
    4: "Target the largest remaining weighted upside. Pay special attention to poor-flight outliers (including overload); test bounded gain changes, not a slower cascade.",
    5: "Use measured flight-by-flight RMSE, PSD, and real/dynamic/reported lag to refine the best candidate. Do not regress already-good axes or equal-motor BIBO behavior.",
    6: "Make a conservative final hill-climb on the best measured candidate; fix any compile/BIBO error first, otherwise optimize the largest remaining weighted upside and preserve exact execution timing.",
}


def propose_twin_patch(
    current_code: str,
    diagnosis: str,
    attempt_idx: int,
    tracker: SpendTracker,
    *,
    last_error: str = "",
    model: str = DEFAULT_MODEL,
) -> tuple[str, dict[str, Any]]:
    """Request one Rust replacement guided by receipts and previous K=6 outcomes."""
    attempt = max(1, min(6, int(attempt_idx)))
    error_block = f"\nPrior compile/test error to fix first:\n{last_error[-1800:]}\n" if last_error else ""
    user_prompt = (
        f"Meta v1 cold search attempt {attempt}/6.\n"
        f"Role: {_ATTEMPT_GUIDANCE[attempt]}\n\n"
        "Treat the following diagnosis as measured evidence. Rank changes by its weighted "
        "score upside, state the concrete small experiment in your design, and avoid repeating "
        "failed trajectory ideas. Preserve the API and all stability constraints.\n\n"
        f"{diagnosis}\n{error_block}\n"
        f"Current twin_evolved.rs:\n```rust\n{current_code}\n```\n"
        "Return ONLY one fenced ```rust ... ``` block containing the complete module."
    )
    reply, usage = call_llm(
        SYSTEM_PROMPT,
        user_prompt,
        tracker,
        model=model,
        max_tokens=7000,
        reasoning_effort="medium",
        tag=f"{META_PROPOSE_VERSION}_att{attempt}",
    )
    return extract_fenced_code(reply, lang="rust"), usage
