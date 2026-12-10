"""Canonical Ring-0 TCB paths, SHA-256 tamper-seal, and strict OpenAI SpendTracker."""

from __future__ import annotations

import hashlib
import json
import os
import re
import ssl
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
_HOME = Path.home()

FOUNDRY_ENV_FILE = Path(
    os.environ.get("ALEPH_LOCKSTEP_ENV_FILE", str(_HOME / "Documents/Elodin Foundry/.env.elodin-eval"))
)
DEFAULT_MODEL = os.environ.get("ALEPH_LOCKSTEP_MODEL", "gpt-6-luna")
DEFAULT_MAX_USD_BUDGET = 4.00

IMMUTABLE_TCB_FILES = [
    "crates/lockstep-core/src/lib.rs",
    "crates/lockstep-core/src/shm_proto.rs",
    "crates/lockstep-core/src/twin_types.rs",
    "crates/lockstep-core/src/twin_baseline.rs",
    "crates/lockstep-simd/src/reference.rs",
    "reality/twin_eval_lib.py",
    "tcb/asm_forensics.py",
    "tcb/config.py",
    "tcb/silicon_gate.py",
    "tcb/witness_gate.py",
    "tcb/sgm_gate.py",
]

MUTABLE_AXIS_A_FILE = REPO_ROOT / "crates/lockstep-core/src/fast_marshal.rs"
MUTABLE_AXIS_B_FILE = REPO_ROOT / "crates/lockstep-core/src/twin_evolved.rs"
MUTABLE_META_FILES = [
    REPO_ROOT / "meta_improver/diagnose.py",
    REPO_ROOT / "meta_improver/propose_patch.py",
]

MODEL_PRICING_PER_1M: dict[str, tuple[float, float]] = {
    "gpt-6-luna": (0.10, 0.50),
    "gpt-5-nano": (0.05, 0.40),
    "gpt-5-mini": (0.25, 2.00),
    "gpt-4.1-mini": (0.40, 1.60),
    "gpt-4o-mini": (0.15, 0.60),
}


def compute_tcb_sha256() -> str:
    h = hashlib.sha256()
    for rel in IMMUTABLE_TCB_FILES:
        p = REPO_ROOT / rel
        h.update(rel.encode("utf-8"))
        h.update(b"\x00")
        h.update(p.read_bytes())
        h.update(b"\x00")
    return h.hexdigest()


def cargo_env() -> dict[str, str]:
    env = os.environ.copy()
    env["RUSTUP_TOOLCHAIN"] = "stable"
    if "SSL_CERT_FILE" in env:
        env["CARGO_HTTP_CAINFO"] = env["SSL_CERT_FILE"]
    home = str(Path.home())
    remap = f"--remap-path-prefix={REPO_ROOT}=/aleph-lockstep --remap-path-prefix={home}=/build"
    prev = env.get("RUSTFLAGS", "").strip()
    env["RUSTFLAGS"] = f"{prev} {remap}".strip() if prev else remap
    return env


def load_openai_api_key() -> str | None:
    """Resolve OPENAI_API_KEY in-memory only; never printed, logged, or persisted."""
    key = os.environ.get("OPENAI_API_KEY", "").strip()
    if key:
        return key
    if FOUNDRY_ENV_FILE.is_file():
        for line in FOUNDRY_ENV_FILE.read_text(encoding="utf-8", errors="ignore").splitlines():
            line = line.strip()
            if line.startswith("OPENAI_API_KEY="):
                val = line.split("=", 1)[1].strip().strip('"').strip("'")
                if val:
                    return val
    return None


@dataclass
class SpendTracker:
    max_usd: float = DEFAULT_MAX_USD_BUDGET
    spent_usd: float = 0.0
    calls: int = 0
    prompt_tokens: int = 0
    completion_tokens: int = 0
    history: list[dict[str, Any]] = field(default_factory=list)

    def check_budget(self) -> None:
        if self.spent_usd >= self.max_usd:
            raise RuntimeError(
                f"API budget ceiling exceeded: ${self.spent_usd:.4f} >= ${self.max_usd:.2f}"
            )

    def record(self, model: str, in_tok: int, out_tok: int, tag: str = "") -> float:
        p_in, p_out = MODEL_PRICING_PER_1M.get(model, (0.25, 2.00))
        cost = (in_tok * p_in + out_tok * p_out) / 1_000_000.0
        self.spent_usd += cost
        self.calls += 1
        self.prompt_tokens += in_tok
        self.completion_tokens += out_tok
        self.history.append(
            {
                "call": self.calls,
                "tag": tag,
                "model": model,
                "in_tok": in_tok,
                "out_tok": out_tok,
                "cost_usd": round(cost, 6),
            }
        )
        return cost

    def summary(self) -> dict[str, Any]:
        return {
            "calls": self.calls,
            "prompt_tokens": self.prompt_tokens,
            "completion_tokens": self.completion_tokens,
            "spent_usd": round(self.spent_usd, 6),
            "max_usd": self.max_usd,
        }


def call_llm(
    system_prompt: str,
    user_prompt: str,
    tracker: SpendTracker,
    *,
    model: str = DEFAULT_MODEL,
    max_tokens: int = 8000,
    reasoning_effort: str = "medium",
    tag: str = "",
) -> tuple[str, dict[str, Any]]:
    tracker.check_budget()
    api_key = load_openai_api_key()
    if not api_key:
        raise RuntimeError("OPENAI_API_KEY not found in environment or Foundry .env")

    use_responses = model.startswith(("gpt-6", "gpt-5", "o3", "o4"))
    if use_responses:
        url = "https://api.openai.com/v1/responses"
        payload: dict[str, Any] = {
            "model": model,
            "instructions": system_prompt,
            "input": [{"role": "user", "content": user_prompt}],
            "max_output_tokens": max_tokens,
            "reasoning": {"effort": reasoning_effort},
        }
    else:
        url = "https://api.openai.com/v1/chat/completions"
        payload = {
            "model": model,
            "messages": [
                {"role": "system", "content": system_prompt},
                {"role": "user", "content": user_prompt},
            ],
            "max_tokens": max_tokens,
            "temperature": 0.2,
        }

    req = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {api_key}"},
        method="POST",
    )
    ctx = ssl.create_default_context()
    with urllib.request.urlopen(req, context=ctx, timeout=180) as resp:
        data = json.loads(resp.read().decode("utf-8"))

    if use_responses:
        parts: list[str] = []
        for item in data.get("output") or []:
            if item.get("type") == "message":
                for content in item.get("content") or []:
                    if content.get("type") in ("output_text", "text") and content.get("text"):
                        parts.append(str(content["text"]))
        text = "\n".join(parts).strip() or str(data.get("output_text") or "")
        usage = data.get("usage") or {}
        in_tok = int(usage.get("input_tokens", 0))
        out_tok = int(usage.get("output_tokens", 0))
    else:
        text = data["choices"][0]["message"]["content"] or ""
        usage = data.get("usage", {})
        in_tok = int(usage.get("prompt_tokens", 0))
        out_tok = int(usage.get("completion_tokens", 0))

    cost = tracker.record(model, in_tok, out_tok, tag=tag)
    return text, {
        "model": model,
        "in_tok": in_tok,
        "out_tok": out_tok,
        "cost_usd": round(cost, 6),
    }


def extract_fenced_code(reply: str, lang: str = "rust") -> str:
    pat = rf"```(?:{lang}|rs|py)?\s*\n(.*?)```"
    matches = re.findall(pat, reply, flags=re.DOTALL)
    if matches:
        return max(matches, key=len).strip() + "\n"
    return reply.strip() + "\n"
