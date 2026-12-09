#!/usr/bin/env python3
"""Checks `t3-ui-rune --ui-parity-export` snapshots against the Nightly baselines.

Every check is PASS or FAIL. A failure listed in the expected-failure manifest is XFAIL; any
other failure, and any listed entry that now passes (XPASS) or never ran (STALE), fails the run.
Prints a Markdown scoreboard. Exit codes: 0 clean, 1 regression or stale manifest, 2 bad input.

Optional: with --nightly-pngs, computes SSIM between the Rust and Nightly PNGs (Pillow), and with
--composites-out writes [Nightly | Rust | Diff] composites. SSIM is informational only.
"""

from __future__ import annotations

import argparse
import json
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

FIELDS = {"x": 0, "y": 1, "w": 2, "h": 3}


class InputError(Exception):
    """Unreadable or malformed baselines, manifest or arguments."""


@dataclass
class Check:
    check_id: str
    passed: bool
    detail: str
    status: str = ""
    reason: str = ""


@dataclass
class Pair:
    scenario: str
    appearance: str
    checks: list[Check] = field(default_factory=list)
    missing: bool = False
    ssim: float | None = None

    @property
    def stem(self) -> str:
        return f"{self.scenario}.{self.appearance}"


def load_json(path: Path, what: str) -> Any:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise InputError(f"cannot read {what} {path}: {error}") from error


def fmt(value: Any) -> str:
    if isinstance(value, float):
        return f"{value:g}"
    return json.dumps(value) if not isinstance(value, str) else value


def clip(text: str, limit: int = 80) -> str:
    return text if len(text) <= limit else text[: limit - 1] + "…"


def number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def metric_check(name: str, spec: dict[str, Any], metrics: dict[str, Any]) -> Check:
    check_id = f"metric:{name}"
    if name not in metrics:
        return Check(check_id, False, "missing metric")
    actual = metrics[name]
    tol = spec.get("tol", 0)
    if "expect" in spec and isinstance(spec["expect"], list):
        expect = spec["expect"]
        ok = (
            isinstance(actual, list)
            and len(actual) == len(expect)
            and all(number(a) and abs(a - e) <= tol for a, e in zip(actual, expect))
        )
        return Check(check_id, ok, f"expected {fmt(expect)}±{fmt(tol)}, got {fmt(actual)}")
    if "expect" in spec:
        expect = spec["expect"]
        ok = number(actual) and abs(actual - expect) <= tol
        return Check(check_id, ok, f"expected {fmt(expect)}±{fmt(tol)}, got {fmt(actual)}")
    if "max" in spec:
        ok = number(actual) and actual <= spec["max"]
        return Check(check_id, ok, f"expected <= {fmt(spec['max'])}, got {fmt(actual)}")
    if spec.get("empty"):
        ok = isinstance(actual, list) and not actual
        return Check(check_id, ok, f"expected empty, got {clip(fmt(actual), 200)}")
    if "includes" in spec or "excludes" in spec:
        if not isinstance(actual, list):
            return Check(check_id, False, f"expected a list, got {fmt(actual)}")
        missing = [item for item in spec.get("includes", []) if item not in actual]
        present = [item for item in spec.get("excludes", []) if item in actual]
        detail = []
        if missing:
            detail.append(f"missing {fmt(missing)}")
        if present:
            detail.append(f"unexpected {fmt(present)}")
        return Check(check_id, not detail, "; ".join(detail) or "ok")
    raise InputError(f"metric check {name!r} has no expect, max, empty or includes/excludes")


def scenario_checks(
    scenario: str, appearance: str, spec: dict[str, Any], baselines: dict[str, Any], snapshot: dict[str, Any]
) -> list[Check]:
    checks: list[Check] = []
    problems = []
    if snapshot.get("scenario") != scenario:
        problems.append(f"scenario {fmt(snapshot.get('scenario'))}")
    if snapshot.get("appearance") != appearance:
        problems.append(f"appearance {fmt(snapshot.get('appearance'))}")
    if snapshot.get("viewport") != baselines["viewport"]:
        problems.append(f"viewport {fmt(snapshot.get('viewport'))} (expected {fmt(baselines['viewport'])})")
    checks.append(Check("snapshot", not problems, "; ".join(problems) or "ok"))

    rects: dict[str, list[float]] = snapshot.get("rects") or {}
    texts: list[str] = [text for text in snapshot.get("visible_texts") or [] if isinstance(text, str)]
    metrics: dict[str, Any] = snapshot.get("metrics") or {}

    for key in spec.get("required_rects", []):
        checks.append(Check(f"rect:{key}", key in rects, "present" if key in rects else "not on screen"))
    for key in spec.get("absent_rects", []):
        checks.append(Check(f"absent:{key}", key not in rects, "absent" if key not in rects else f"shown at {fmt(rects[key])}"))
    for rule in spec.get("rect_checks", []):
        key, name = rule["key"], rule["field"]
        check_id = f"rect:{key}.{name}"
        if key not in rects:
            checks.append(Check(check_id, False, "not on screen"))
            continue
        actual = rects[key][FIELDS[name]]
        tol = rule.get("tol", 0)
        checks.append(
            Check(check_id, abs(actual - rule["expect"]) <= tol, f"expected {fmt(rule['expect'])}±{fmt(tol)}, got {fmt(actual)}")
        )
    for rule in spec.get("metric_checks", []):
        checks.append(metric_check(rule["metric"], rule, metrics))
    stripped = {text.strip() for text in texts}
    for value in spec.get("required_texts", []):
        checks.append(Check(f"text:{value}", value in stripped, "shown" if value in stripped else "not shown"))
    for value in spec.get("required_substrings", []):
        found = any(value in text for text in texts)
        checks.append(Check(f"substring:{value}", found, "shown" if found else "not shown"))
    for value in spec.get("forbidden_substrings", []):
        offender = next((text for text in texts if value in text), None)
        checks.append(
            Check(f"forbidden:{value}", offender is None, "absent" if offender is None else f"shown in {clip(offender)!r}")
        )
    problems_list = snapshot.get("audit_problems") or []
    limit = spec.get("max_audit_problems", 0)
    detail = f"{len(problems_list)} problems (max {limit})"
    if len(problems_list) > limit:
        detail += ": " + " | ".join(clip(str(problem), 120) for problem in problems_list[:3])
    checks.append(Check("audit", len(problems_list) <= limit, detail))
    return checks


def xfail_reason(xfails: dict[str, Any], scenario: str, appearance: str, check_id: str) -> str | None:
    for key in (f"{scenario}.{appearance}", f"{scenario}.*"):
        entry = xfails.get(key) or {}
        if check_id in entry:
            return str(entry[check_id])
    return None


def resolve(pairs: list[Pair], xfails: dict[str, Any], only: set[str]) -> list[str]:
    """Marks every check PASS/FAIL/XFAIL/XPASS; answers the STALE manifest entries (those of the
    `only` scenarios when a filter is given)."""
    ran: set[tuple[str, str]] = set()
    for pair in pairs:
        for check in pair.checks:
            ran.add((pair.stem, check.check_id))
            reason = xfail_reason(xfails, pair.scenario, pair.appearance, check.check_id)
            if reason is not None:
                check.reason = reason
            if check.passed:
                check.status = "XPASS" if reason is not None else "PASS"
            else:
                check.status = "XFAIL" if reason is not None else "FAIL"
    appearances = {pair.appearance for pair in pairs}
    stale = []
    for key, entry in xfails.items():
        scenario, _, appearance = key.rpartition(".")
        if only and scenario not in only:
            continue
        targets = sorted(appearances) if appearance == "*" else [appearance]
        for check_id in entry or {}:
            if not any((f"{scenario}.{target}", check_id) in ran for target in targets):
                stale.append(f"{key} {check_id}")
    return stale


def ssim(left: Any, right: Any) -> float:
    """Mean SSIM over non-overlapping 8x8 blocks of two same-size grayscale images."""
    c1, c2 = (0.01 * 255) ** 2, (0.03 * 255) ** 2
    width, height = left.size
    a, b = list(left.getdata()), list(right.getdata())
    scores = []
    for top in range(0, height - 7, 8):
        for left_x in range(0, width - 7, 8):
            xs = [a[(top + dy) * width + left_x + dx] for dy in range(8) for dx in range(8)]
            ys = [b[(top + dy) * width + left_x + dx] for dy in range(8) for dx in range(8)]
            mx, my = sum(xs) / 64, sum(ys) / 64
            vx = sum((x - mx) ** 2 for x in xs) / 63
            vy = sum((y - my) ** 2 for y in ys) / 63
            cov = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / 63
            scores.append(((2 * mx * my + c1) * (2 * cov + c2)) / ((mx * mx + my * my + c1) * (vx + vy + c2)))
    return sum(scores) / len(scores) if scores else 1.0


def compare_images(pairs: list[Pair], rust_dir: Path, nightly_dir: Path, composites: Path | None) -> None:
    try:
        from PIL import Image, ImageChops, ImageDraw
    except ImportError:
        print("note: Pillow is not installed; skipping SSIM and composites", file=sys.stderr)
        return
    if composites is not None:
        composites.mkdir(parents=True, exist_ok=True)
    for pair in pairs:
        rust_png, nightly_png = rust_dir / f"{pair.stem}.png", nightly_dir / f"{pair.stem}.png"
        if not (rust_png.exists() and nightly_png.exists()):
            continue
        rust, nightly = Image.open(rust_png).convert("RGB"), Image.open(nightly_png).convert("RGB")
        small = (720, 450)
        pair.ssim = ssim(
            nightly.convert("L").resize(small, Image.BILINEAR), rust.convert("L").resize(small, Image.BILINEAR)
        )
        if composites is None:
            continue
        rust_sized = rust.resize(nightly.size, Image.BILINEAR)
        diff = ImageChops.difference(nightly, rust_sized).point(lambda value: min(255, value * 4))
        width, height = nightly.size
        sheet = Image.new("RGB", (width * 3, height), "black")
        draw = ImageDraw.Draw(sheet)
        for index, (label, panel) in enumerate((("Nightly", nightly), ("Rust", rust_sized), ("Diff", diff))):
            sheet.paste(panel, (index * width, 0))
            draw.rectangle([index * width, 0, index * width + 90, 22], fill="black")
            draw.text((index * width + 6, 5), label, fill="white")
        sheet.save(composites / f"{pair.stem}.composite.png")


def status_of(pair: Pair) -> str:
    if pair.missing:
        return "MISSING"
    counts = {name: sum(check.status == name for check in pair.checks) for name in ("FAIL", "XFAIL", "XPASS")}
    parts = [f"{name} ({count})" for name, count in counts.items() if count]
    return ", ".join(parts) or "PASS"


def scoreboard(pairs: list[Pair]) -> list[str]:
    with_ssim = any(pair.ssim is not None for pair in pairs)
    head = "| Scenario | Appearance | Checks | Status |" + (" SSIM |" if with_ssim else "")
    rule = "| --- | --- | --- | --- |" + (" --- |" if with_ssim else "")
    lines = ["## UI parity scoreboard", "", head, rule]
    for pair in pairs:
        passed = sum(check.status == "PASS" for check in pair.checks)
        row = f"| {pair.scenario} | {pair.appearance} | {passed}/{len(pair.checks)} | {status_of(pair)} |"
        if with_ssim:
            row += f" {pair.ssim:.3f} |" if pair.ssim is not None else " - |"
        lines.append(row)
    return lines


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rust-dir", required=True, type=Path)
    parser.add_argument("--baselines", required=True, type=Path)
    parser.add_argument("--xfail", required=True, type=Path)
    parser.add_argument("--scenario", action="append", default=[], help="only this scenario (repeatable)")
    parser.add_argument("--nightly-pngs", type=Path, help="Nightly PNGs named <scenario>.<appearance>.png")
    parser.add_argument("--composites-out", type=Path, help="write [Nightly | Rust | Diff] composites here")
    parser.add_argument("--markdown-out", type=Path, help="also write the scoreboard here")
    return parser.parse_args(argv)


def run(args: argparse.Namespace) -> int:
    baselines = load_json(args.baselines, "baselines")
    manifest = load_json(args.xfail, "xfail manifest")
    if not isinstance(baselines, dict) or not isinstance(baselines.get("scenarios"), dict):
        raise InputError(f"{args.baselines}: no scenarios")
    if not isinstance(manifest, dict) or manifest.get("version") != 1 or not isinstance(manifest.get("xfails"), dict):
        raise InputError(f"{args.xfail}: expected {{\"version\": 1, \"xfails\": {{...}}}}")
    if args.composites_out is not None and args.nightly_pngs is None:
        raise InputError("--composites-out needs --nightly-pngs")
    scenarios: dict[str, Any] = baselines["scenarios"]
    unknown = [slug for slug in args.scenario if slug not in scenarios]
    if unknown:
        raise InputError(f"unknown --scenario {', '.join(unknown)}")
    selected = set(args.scenario) or set(scenarios)

    pairs: list[Pair] = []
    for scenario, spec in scenarios.items():
        if scenario not in selected:
            continue
        for appearance in baselines.get("appearances", ["light", "dark"]):
            pair = Pair(scenario, appearance)
            path = args.rust_dir / f"{scenario}.{appearance}.snapshot.json"
            try:
                snapshot = json.loads(path.read_text(encoding="utf-8"))
                if not isinstance(snapshot, dict):
                    raise ValueError("not a JSON object")
            except (OSError, ValueError) as error:
                pair.missing = True
                pair.checks.append(Check("snapshot", False, f"{path.name}: {error}"))
            else:
                pair.checks = scenario_checks(scenario, appearance, spec, baselines, snapshot)
            pairs.append(pair)

    stale = resolve(pairs, manifest["xfails"], set(args.scenario))
    if args.nightly_pngs is not None:
        compare_images(pairs, args.rust_dir, args.nightly_pngs, args.composites_out)

    lines = scoreboard(pairs)
    flagged = [(pair, check) for pair in pairs for check in pair.checks if check.status != "PASS"]
    if flagged or stale:
        lines += ["", "### Details", ""]
        for pair, check in flagged:
            line = f"- {check.status} {pair.stem} {check.check_id} — {check.detail}"
            if check.status == "XFAIL":
                line += f" (tracked: {check.reason})"
            elif check.status == "XPASS":
                line += " (now passes: remove it from the xfail manifest)"
            lines.append(line)
        lines += [f"- STALE {entry} — no such check ran: remove it from the xfail manifest" for entry in stale]
    total = sum(len(pair.checks) for pair in pairs)
    counts = {name: sum(check.status == name for _, check in flagged) for name in ("XFAIL", "FAIL", "XPASS")}
    passed = total - len(flagged)
    lines += [
        "",
        f"Totals: {total} checks, {passed} passed, {counts['XFAIL']} xfail, {counts['FAIL']} unexpected failures, "
        f"{counts['XPASS'] + len(stale)} stale xfails",
    ]
    report = "\n".join(lines)
    print(report)
    if args.markdown_out is not None:
        args.markdown_out.write_text(report + "\n", encoding="utf-8")
    if counts["FAIL"]:
        print("error: unexpected parity failures: fix the regression or add a tracked xfail entry", file=sys.stderr)
    if counts["XPASS"] or stale:
        print("error: stale xfail entries: remove them from the manifest", file=sys.stderr)
    return 1 if counts["FAIL"] or counts["XPASS"] or stale else 0


def main(argv: list[str] | None = None) -> int:
    try:
        return run(parse_args(sys.argv[1:] if argv is None else argv))
    except InputError as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
