#!/usr/bin/env python3
"""Cross-check the native Rune shell against Nightly's TypeScript source.

Reads the web client (`apps/web/src`, `packages/*/src`) and the Rust UI crates and fails, with
the missing entries named, when a structure Nightly ships has no Rust counterpart: the right
split pane's surfaces and their keys, the Settings navigation, the thread details sections and
the sidebar's primitives. Stdlib only, so `python3 -I` runs it.

  audit_nightly_surface_parity.py [--repo ROOT] [--nightly-root DIR] [--self-test]

Exit codes: 0 clean (or no `apps/web/src` to read), 1 a failed check or a stale expected gap,
2 unreadable input.
"""

from __future__ import annotations

import argparse
import re
import shutil
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

RUST_APP = "rust/crates/t3-ui-rune/src/app.rs"
RUST_SURFACES = "rust/crates/t3-ui-rune/src/view/surfaces.rs"
RUST_SETTINGS = "rust/crates/t3-ui-rune/src/view/settings/state.rs"
RUST_INSPECTOR = "rust/crates/t3-ui-rune/src/view/inspector.rs"
RUST_SIDEBAR = "rust/crates/t3-ui-rune/src/view/sidebar.rs"
RUST_SIDEBAR_MODEL = "rust/crates/t3-client-runtime/src/view_model/sidebar.rs"
RUST_VIEW_MODEL = "rust/crates/t3-client-runtime/src/view_model.rs"

WEB = "apps/web/src"
WEB_COMPONENTS = f"{WEB}/components"

# Gaps the native client tracks on purpose. Strict: a listed gap that no longer fails is stale.
EXPECTED_GAPS = {
    "settings-nav:/settings/secrets": (
        "Secrets shows only when an environment enables secret providers; the native client "
        "has no secrets page yet."
    ),
}

# (check, Nightly file, Nightly markers, Rust file, Rust markers): every marker must appear.
MARKER_CHECKS = [
    ("chat-details:Open in", f"{WEB_COMPONENTS}/chat/OpenInPicker.tsx", ["Open in"],
     RUST_INSPECTOR, ['"Open in {}"']),
    ("chat-details:Add project script", f"{WEB_COMPONENTS}/ProjectScriptsControl.tsx",
     ["Add project script"], RUST_INSPECTOR, ['"Add project script"']),
    ("chat-details:Linked PRs", f"{WEB_COMPONENTS}/chat/ThreadDetailsPrRows.tsx",
     ["ThreadDetailsMoreButton"], RUST_INSPECTOR, ['"thread-details/pr/{}"']),
    ("chat-details:Show N more", f"{WEB_COMPONENTS}/chat/ThreadDetailsControl.tsx",
     ["Show <Var>"], RUST_INSPECTOR, ['"Show {} more"', '"Show less"']),
    ("chat-details:Changes", f"{WEB_COMPONENTS}/GitActionsControl.tsx", ["Changes"],
     RUST_INSPECTOR, ['"Changes"']),
    ("chat-details:Lineage", f"{WEB_COMPONENTS}/chat/ThreadRelationshipsControl.tsx",
     ["Lineage", "running"], RUST_INSPECTOR, ['"Lineage · {running} running"', '"Lineage"']),
    ("chat-details:Previous agents", f"{WEB_COMPONENTS}/chat/ThreadRelationshipsControl.tsx",
     ["Previous agents"], RUST_INSPECTOR, ['"Previous agents"']),
    ("sidebar:Shelves", f"{WEB_COMPONENTS}/Sidebar.tsx",
     ["Pinned", "Working", "Snoozed", "Settled"], RUST_SIDEBAR,
     ['"Working"', '"Snoozed"', '"Settled"', "fn pinned_label"]),
    ("sidebar:Hover card", f"{WEB_COMPONENTS}/sidebar/SidebarThreadRow.tsx",
     ["ThreadHoverCard"], RUST_SIDEBAR, ['"sidebar/hover-card"']),
    ("sidebar:Header new thread", f"{WEB_COMPONENTS}/sidebar/SidebarThreadHeader.tsx",
     ["SquarePenIcon"], RUST_SIDEBAR, ["icons::SQUARE_PEN"]),
    ("sidebar:Header projects", f"{WEB_COMPONENTS}/Sidebar.tsx", ["FolderIcon"], RUST_SIDEBAR,
     ["icons::FOLDER,"]),
    ("sidebar:Footer update pill", f"{WEB_COMPONENTS}/sidebar/DesktopUpdateStatusIcon.tsx",
     ["CircleArrowUpIcon", "RefreshIcon"], RUST_SIDEBAR,
     ["icons::CIRCLE_ARROW_UP", "icons::REFRESH", '"sidebar/update"']),
    ("sidebar:Per-thread drafts", f"{WEB}/composerDraftStore.ts", ["draftsByThreadKey"],
     RUST_APP, ["composer_drafts: HashMap<String, ComposerDraft>"]),
    ("sidebar:Settled predicate", "packages/client-runtime/src/state/threadList.ts",
     ['thread.settledOverride === "settled"'], RUST_SIDEBAR_MODEL,
     ["thread.settled_override == Some(OrchestrationV2SettledOverride::Settled)"]),
    ("sidebar:Listed lineage", "packages/contracts/src/orchestrationV2.ts",
     ["lineage.workflowStep !== true", 'lineage.relationshipToParent !== "subagent"'],
     RUST_VIEW_MODEL, ['"workflowStep"', '"sideChat"', 'Some("subagent")']),
]


class InputError(Exception):
    """A file the audit reads is missing or no longer has the shape it parses."""


@dataclass
class Result:
    check: str
    problems: list[str]


def read(root: Path, relative: str) -> str:
    path = root / relative
    try:
        return path.read_text(encoding="utf-8")
    except OSError as error:
        raise InputError(f"{path}: {error}") from error


def block(text: str, start: str, end: re.Pattern[str], where: str) -> str:
    """The text from the first `start` to the first line matching `end` after it."""
    at = text.find(start)
    if at < 0:
        raise InputError(f"{where}: no `{start}`")
    tail = text[at:]
    stop = end.search(tail)
    return tail[: stop.end()] if stop else tail


def rust_arms(text: str, function: str, value: str, where: str) -> dict[str, str]:
    """`Self::Variant => <value>,` arms of `function`'s match, by variant."""
    body = block(text, function, re.compile(r"^    }$", re.M), where)
    return dict(re.findall(r"Self::(\w+) => " + value + ",", body))


def surfaces(nightly: Path, repo: Path) -> list[Result]:
    web = read(nightly, f"{WEB_COMPONENTS}/RightPanelTabs.tsx")
    actions = block(web, "const actions = [", re.compile(r"^\s*\] as const;", re.M),
                    "RightPanelTabs.tsx")
    pairs = re.findall(r'label:\s*msg\("([^"]+)"\)[\s\S]*?shortcut:\s*"([A-Z])"', actions)
    if not pairs:
        raise InputError("RightPanelTabs.tsx: no surface actions parsed")
    app = read(repo, RUST_APP)
    impl = block(app, "impl Surface {", re.compile(r"^}$", re.M), RUST_APP)
    labels = rust_arms(impl, "pub fn label(self)", r'"([^"]+)"', RUST_APP)
    letters = rust_arms(impl, "pub fn shortcut(self)", r"'([A-Z])'", RUST_APP)
    order_match = re.search(r"pub const ALL: \[Self; \d+\] = \[([^\]]*)\]", impl)
    order = re.findall(r"Self::(\w+)", order_match.group(1)) if order_match else []
    rust = {labels[variant]: (letters.get(variant), index)
            for index, variant in enumerate(order) if variant in labels}
    problems = []
    for label, letter in pairs:
        if label not in rust:
            problems.append(f"Nightly's `{label} ({letter})` has no Rust surface ({RUST_APP})")
        elif rust[label][0] != letter:
            problems.append(f"`{label}` opens with {rust[label][0]} in Rust, {letter} on Nightly")
    known = [rust[label][1] for label, _ in pairs if label in rust]
    if known != sorted(known):
        problems.append("the launcher's order differs from Nightly's: "
                        + ", ".join(label for label, _ in pairs))
    if "Open a surface" not in web:
        problems.append("Nightly no longer says `Open a surface` (RightPanelTabs.tsx)")
    if '"Open a surface"' not in read(repo, RUST_SURFACES):
        problems.append(f"no `Open a surface` launcher in {RUST_SURFACES}")
    return [Result("surfaces", problems)]


def settings_nav(nightly: Path, repo: Path) -> list[Result]:
    web = read(nightly, f"{WEB_COMPONENTS}/settings/settingsSearch.ts")
    groups = block(web, "const ALL_SETTINGS_NAV_GROUPS", re.compile(r"^\];", re.M),
                   "settingsSearch.ts")
    paths = list(dict.fromkeys(re.findall(r'"(/settings/[a-z-]+)"', groups)))
    if not paths:
        raise InputError("settingsSearch.ts: no settings navigation paths parsed")
    label_pattern = re.compile(
        r'"(/settings/[a-z-]+)":\s*msg(?:\("([^"]+)"\)|\(\{[^}]*\}\)`([^`]+)`)')
    labels: dict[str, str] = {}
    for name in ("SETTINGS_SECTION_LABELS", "SETTINGS_NAV_LABELS"):
        table = block(web, f"export const {name}", re.compile(r"^};", re.M), "settingsSearch.ts")
        for path, plain, tagged in label_pattern.findall(table):
            labels[path] = plain or tagged
    state = read(repo, RUST_SETTINGS)
    slugs = rust_arms(state, "pub fn slug(self)", r'"([^"]+)"', RUST_SETTINGS)
    rust_labels = rust_arms(state, "pub fn label(self)", r'"([^"]+)"', RUST_SETTINGS)
    by_slug = {slug: rust_labels.get(variant) for variant, slug in slugs.items()}
    results = []
    for path in paths:
        slug = path.removeprefix("/settings/")
        problems = []
        if slug not in by_slug:
            problems.append(f"no Rust settings page for `{path}` ({RUST_SETTINGS})")
        elif path in labels and by_slug[slug] != labels[path]:
            problems.append(f"`{path}` reads `{by_slug[slug]}` in Rust, `{labels[path]}` on Nightly")
        results.append(Result(f"settings-nav:{path}", problems))
    return results


def markers(nightly: Path, repo: Path) -> list[Result]:
    results = []
    for check, web_file, web_markers, rust_file, rust_markers in MARKER_CHECKS:
        web = read(nightly, web_file)
        rust = read(repo, rust_file)
        problems = [f"Nightly's {web_file} no longer has `{marker}`"
                    for marker in web_markers if marker not in web]
        problems += [f"{rust_file} lacks `{marker}` (Nightly: {web_file})"
                     for marker in rust_markers if marker not in rust]
        results.append(Result(check, problems))
    return results


def audit(repo: Path, nightly: Path, out=sys.stdout) -> int:
    if not (nightly / WEB).is_dir():
        print(f"SKIP: no {WEB} under {nightly}", file=out)
        return 0
    try:
        results = surfaces(nightly, repo) + settings_nav(nightly, repo) + markers(nightly, repo)
    except InputError as error:
        print(f"error: {error}", file=out)
        return 2
    failed = 0
    for result in results:
        gap = EXPECTED_GAPS.get(result.check)
        if gap is not None:
            if result.problems:
                print(f"GAP  {result.check}: {gap}", file=out)
            else:
                failed += 1
                print(f"FAIL stale-gap:{result.check}: it passes now; remove it from "
                      "EXPECTED_GAPS", file=out)
            continue
        if result.problems:
            failed += 1
            print(f"FAIL {result.check}: " + "; ".join(result.problems), file=out)
        else:
            print(f"PASS {result.check}", file=out)
    checked = {result.check for result in results}
    for key in EXPECTED_GAPS.keys() - checked:
        failed += 1
        print(f"FAIL stale-gap:{key}: the check no longer runs", file=out)
    print(f"audit_nightly_surface_parity: {len(results)} checks, {failed} failed", file=out)
    return 1 if failed else 0


def self_test(repo: Path, nightly: Path) -> int:
    """The audit passes on a copy of the Rust sources and fails on each planted drift."""
    files = sorted({RUST_APP, RUST_SURFACES, RUST_SETTINGS, RUST_INSPECTOR, RUST_SIDEBAR,
                    RUST_SIDEBAR_MODEL, RUST_VIEW_MODEL})
    cases = [
        ("unmodified", None, None, None, 0),
        ("surfaces", RUST_APP, 'Self::SideChat => "Side chat",\n', "", "FAIL surfaces"),
        ("chat-details", RUST_INSPECTOR, '"Previous agents"', '"Earlier agents"',
         "FAIL chat-details:Previous agents"),
        ("settings-nav", RUST_SETTINGS, 'Self::Archive => "archived",\n', "",
         "FAIL settings-nav:/settings/archived"),
    ]

    class Sink:
        def __init__(self) -> None:
            self.text = ""

        def write(self, text: str) -> None:
            self.text += text

    for name, target, find, replace, expected in cases:
        with tempfile.TemporaryDirectory(prefix="nightly-audit-") as scratch:
            root = Path(scratch)
            for relative in files:
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(repo / relative, root / relative)
            if target is not None:
                path = root / target
                text = path.read_text(encoding="utf-8")
                if find not in text:
                    print(f"self-test: case {name}: `{find.strip()}` is not in {target}")
                    return 1
                path.write_text(text.replace(find, replace), encoding="utf-8")
            sink = Sink()
            code = audit(root, nightly, out=sink)
        if expected == 0:
            if code != 0:
                print(f"self-test: the unmodified copy fails:\n{sink.text}")
                return 1
        elif code != 1 or expected not in sink.text:
            print(f"self-test: case {name} did not fail as `{expected}` (exit {code}):\n"
                  f"{sink.text}")
            return 1
    print(f"self-test: ok ({len(cases)} cases)")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    default_repo = Path(__file__).resolve().parents[3]
    parser.add_argument("--repo", type=Path, default=default_repo,
                        help="the checkout whose rust/ is audited")
    parser.add_argument("--nightly-root", type=Path,
                        help="the checkout whose apps/web and packages are Nightly (default: --repo)")
    parser.add_argument("--self-test", action="store_true",
                        help="prove the audit fails on planted drift")
    args = parser.parse_args()
    nightly = args.nightly_root or args.repo
    if args.self_test:
        if not (nightly / WEB).is_dir():
            print(f"SKIP: no {WEB} under {nightly}")
            return 0
        return self_test(args.repo, nightly)
    return audit(args.repo, nightly)


if __name__ == "__main__":
    sys.exit(main())
