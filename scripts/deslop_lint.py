#!/usr/bin/env python3
"""Strict deslop and leak auditor for docs, observatory UI, evidence JSONs, and embedded binaries."""

from __future__ import annotations

import argparse
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

TEXT_DOCS = [
    ROOT / "README.md",
    ROOT / "DESIGN.md",
    ROOT / "PR_DESCRIPTION.md",
]

UI_FILES = [
    ROOT / "observatory/dashboard/index.html",
    ROOT / "observatory/dashboard/app.js",
    ROOT / "observatory/dashboard/style.css",
]

BUZZWORDS = [
    "delve",
    "tapestry",
    "realm",
    "game-changer",
    "revolutionary",
    "seamlessly",
    "seamless",
    "holistic",
    "synergy",
    "elevate",
    "empower",
    "unleash",
    "supercharge",
    "cutting-edge",
    "paradigm shift",
    "transformative",
    "leverage",
    "foster",
    "pivotal",
    "spearhead",
    "vibrant",
    "meticulous",
    "underscore",
    "testament",
    "beacon",
    "plain english",
    "natural english",
]

EMOJI_RE = re.compile(
    "["
    "\U0001F300-\U0001F6FF"
    "\U0001F700-\U0001F77F"
    "\U0001F780-\U0001F7FF"
    "\U0001F800-\U0001F8FF"
    "\U0001F900-\U0001F9FF"
    "\U0001FA00-\U0001FAFF"
    "\u2600-\u26FF"
    "\u2700-\u27BF"
    "]"
)

PLURAL_PRONOUN_RE = re.compile(r"\b(we|our|ours|us)\b", re.IGNORECASE)
FENCED_CODE_RE = re.compile(r"```.*?```", re.DOTALL)
INLINE_CODE_RE = re.compile(r"`[^`]+`")


def strip_markdown_code(text: str) -> str:
    no_fenced = FENCED_CODE_RE.sub(" ", text)
    return INLINE_CODE_RE.sub(" ", no_fenced)


def check_text_file(path: pathlib.Path, strict_solo: bool, forbid_bold: bool, is_code: bool = False) -> list[str]:
    errs: list[str] = []
    if not path.exists():
        return [f"MISSING: {path.relative_to(ROOT)}"]
    raw = path.read_text(encoding="utf-8")
    rel = str(path.relative_to(ROOT))

    if "/Users/" in raw:
        errs.append(f"{rel}: contains '/Users/' path leak")
    if "\u2014" in raw:
        errs.append(f"{rel}: contains em-dash (U+2014)")
    if " \u2013 " in raw:
        errs.append(f"{rel}: contains spaced en-dash (U+2013)")
    if EMOJI_RE.search(raw):
        errs.append(f"{rel}: contains emoji glyph")

    if not is_code:
        prose = strip_markdown_code(raw)
        low = prose.lower()
        for bw in BUZZWORDS:
            if re.search(rf"\b{re.escape(bw)}\b", low):
                errs.append(f"{rel}: forbidden buzzword '{bw}'")
        if strict_solo:
            for m in PLURAL_PRONOUN_RE.finditer(prose):
                ctx = prose[max(0, m.start() - 25) : min(len(prose), m.end() + 25)].replace("\n", " ")
                errs.append(f"{rel}: plural pronoun '{m.group(0)}' in '{ctx}'")
        if forbid_bold and "**" in prose:
            errs.append(f"{rel}: inline '**bold**' forbidden in README body/lists/tables")
    return errs


def check_binary_leaks(path: pathlib.Path) -> list[str]:
    if not path.exists():
        return []
    data = path.read_bytes()
    if b"/Users/" in data:
        return [f"{path.relative_to(ROOT)}: binary contains '/Users/' path leak"]
    return []


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--strict-solo", action="store_true", help="Forbid plural pronouns we/our/ours/us in docs")
    args = ap.parse_args()

    errors: list[str] = []
    for doc in TEXT_DOCS:
        errors.extend(check_text_file(doc, strict_solo=args.strict_solo, forbid_bold=(doc.name == "README.md")))
    for ui in UI_FILES:
        errors.extend(check_text_file(ui, strict_solo=False, forbid_bold=False, is_code=(ui.suffix in (".js", ".css"))))

    # Evidence JSONs and dashboard data.json
    for jf in sorted(list((ROOT / "evidence").glob("*.json")) + [ROOT / "observatory/dashboard/data.json"]):
        if jf.exists():
            txt = jf.read_text(encoding="utf-8", errors="ignore")
            if "/Users/" in txt:
                errors.append(f"{jf.relative_to(ROOT)}: JSON contains '/Users/' path leak")

    # Embedded binaries (Cortex-M7 ELF and WASM32)
    for bin_path in [
        ROOT / "observatory/dashboard/lockstep_wasm.wasm",
        ROOT / "crates/lockstep-m7-elf/target/thumbv7em-none-eabihf/release/lockstep_m7.elf",
    ]:
        errors.extend(check_binary_leaks(bin_path))

    if errors:
        print("DESLOP LINT FAILED:")
        for e in errors:
            print(f"  - {e}")
        return 1

    print(
        f"DESLOP LINT PASS (--strict-solo={args.strict_solo}): "
        f"{len(TEXT_DOCS)} docs, {len(UI_FILES)} UI files, evidence JSONs, and binaries clean."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
