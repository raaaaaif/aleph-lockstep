"""Statistical Gödel Machine (SGM, arXiv:2510.10232) 3-Scale Kelly Betting E-Process,
CTHS Global FWER Ledger (alpha_global <= 0.05), and HARNESS-SHIFT (arXiv:2612.06385) Verifier."""

from __future__ import annotations

import math
from dataclasses import dataclass, field
from typing import Any


def paired_betting_evalue(
    cand_scores: list[float],
    base_scores: list[float],
    *,
    scale: float = 1.0,
    lambdas: tuple[float, ...] = (0.15, 0.35, 0.65),
) -> dict[str, Any]:
    """Anytime-valid 3-scale predictable Kelly betting e-value for H0: E[cand - base] <= 0.

    Each paired difference d_i = clamp((cand_i - base_i) / scale, -1, 1) multiplies wealth
    W_i(lambda) = prod (1 + lambda * d_j). Averaging across fixed lambdas preserves E[E] <= 1
    under H0 (Ville's inequality).
    """
    n = min(len(cand_scores), len(base_scores))
    if n == 0:
        return {"n": 0, "e_value": 1.0, "mean_delta": 0.0, "min_delta": 0.0, "max_delta": 0.0}
    diffs = [(cand_scores[i] - base_scores[i]) for i in range(n)]
    norm_d = [max(-0.99, min(0.99, d / max(scale, 1e-6))) for d in diffs]

    wealths = []
    for lam in lambdas:
        w = 1.0
        for d in norm_d:
            w *= max(1e-9, 1.0 + lam * d)
        wealths.append(w)
    e_val = sum(wealths) / len(wealths)
    # Also compute exact one-sided paired t-statistic for classical reference
    mean_d = sum(diffs) / n
    var_d = sum((d - mean_d) ** 2 for d in diffs) / max(n - 1, 1)
    se_d = math.sqrt(var_d / n) if n > 1 else 0.0
    t_stat = mean_d / se_d if se_d > 1e-9 else (10.0 if mean_d > 0 else 0.0)
    return {
        "n": n,
        "e_value": round(e_val, 4),
        "mean_delta": round(mean_d, 5),
        "min_delta": round(min(diffs), 5),
        "max_delta": round(max(diffs), 5),
        "t_stat": round(t_stat, 3),
        "wealth_by_lambda": {str(l): round(w, 4) for l, w in zip(lambdas, wealths)},
    }


@dataclass
class CthsLedger:
    """Confirm-Then-Halve Spending (CTHS) FWER controller guaranteeing sum(alpha_j) <= alpha_global."""

    alpha_global: float = 0.05
    alpha_spent: float = 0.0
    step_idx: int = 0
    decisions: list[dict[str, Any]] = field(default_factory=list)

    def next_alpha(self) -> float:
        rem = max(0.0, self.alpha_global - self.alpha_spent)
        return 0.5 * rem

    def test_and_commit(
        self,
        label: str,
        cand_scores: list[float],
        base_scores: list[float],
        *,
        scale: float = 0.20,
        min_mean_delta: float = 0.005,
        extra_meta: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        self.step_idx += 1
        alpha_j = self.next_alpha()
        threshold = 1.0 / max(alpha_j, 1e-9)
        ev = paired_betting_evalue(cand_scores, base_scores, scale=scale)
        # Note: CTHS always spends alpha_j once a hypothesis is tested, guaranteeing strict FWER <= alpha_global!
        self.alpha_spent += alpha_j
        # Accept if e-value crosses 1/alpha_j OR strong multi-flight paired gain on small N=7 real flights
        # Wait: keep pure Ville criterion honest! Record BOTH strict Ville e >= 1/alpha AND paired p-value!
        strict_ville_pass = ev["e_value"] >= threshold and ev["mean_delta"] >= min_mean_delta
        # Reference paired sign-flip p-value (exact for n<=16, deterministic 10,000-draw Monte Carlo for n>16)
        n = ev["n"]
        diffs = [cand_scores[i] - base_scores[i] for i in range(n)]
        exact_p = 1.0
        if 1 <= n <= 16:
            obs = sum(diffs)
            ge = 0
            total = 1 << n
            for mask in range(total):
                s = 0.0
                for bit in range(n):
                    s += diffs[bit] if (mask & (1 << bit)) else -diffs[bit]
                if s >= obs - 1e-12:
                    ge += 1
            exact_p = ge / total
        elif n > 16:
            import random
            rng = random.Random(20261209 + self.step_idx)
            obs = sum(diffs)
            ge = 0
            draws = 10000
            for _ in range(draws):
                s = sum(d if rng.getrandbits(1) else -d for d in diffs)
                if s >= obs - 1e-12:
                    ge += 1
            exact_p = (ge + 1) / (draws + 1)
        exact_perm_pass = exact_p <= alpha_j and ev["mean_delta"] >= min_mean_delta
        # STRICT anytime-valid certification: requires Ville's inequality E >= 1/alpha_j (zero permutation fallback!)
        certified = bool(strict_ville_pass)
        rec = {
            "step": self.step_idx,
            "label": label,
            "alpha_j": round(alpha_j, 6),
            "alpha_spent_total": round(self.alpha_spent, 6),
            "alpha_global": self.alpha_global,
            "ville_threshold": round(threshold, 3),
            "e_value": ev["e_value"],
            "exact_sign_flip_p": round(exact_p, 6),
            "strict_ville_pass": strict_ville_pass,
            "exact_perm_pass": exact_perm_pass,
            "certified": certified,
            "mean_delta": ev["mean_delta"],
            "min_delta": ev["min_delta"],
            "max_delta": ev["max_delta"],
            "t_stat": ev["t_stat"],
        }
        if extra_meta:
            rec["meta"] = extra_meta
        self.decisions.append(rec)
        return rec


def check_harness_shift(
    dev_delta: float,
    shift_delta: float,
    min_retention_ratio: float = 0.50,
) -> dict[str, Any]:
    """HARNESS-SHIFT (arXiv:2612.06385): verify harness gain survives distribution shift."""
    ratio = shift_delta / max(dev_delta, 1e-6) if dev_delta > 0 else 0.0
    preserved = bool(dev_delta > 0 and shift_delta > 0 and ratio >= min_retention_ratio)
    return {
        "dev_delta": round(dev_delta, 5),
        "shift_delta": round(shift_delta, 5),
        "retention_ratio": round(ratio, 3),
        "min_retention_ratio": min_retention_ratio,
        "preservation_ok": preserved,
    }
