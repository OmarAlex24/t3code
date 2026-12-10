#!/usr/bin/env python3
"""Cross-check the native Rune shell against Nightly's TypeScript source.

Reads the web client (`apps/web/src`, `packages/*/src`) and the Rust UI crates and fails, with
the missing entries named, when a structure Nightly ships has no Rust counterpart: the right
split pane's surfaces and their keys, which of them render a real surface rather than a stub,
the pane's per-thread state, the Settings navigation and pages, the thread details sections and
the project script dialog, the sidebar's primitives, and — beyond enum names — the content-level
parity of the Settings pages, Providers, Usage, the main workspace interactions, and the R3
trademark hygiene (no `T3 Code` wordmark, bundle ID or asset reuse). Stdlib only, so
`python3 -I` runs it.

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
RUST_FILES = "rust/crates/t3-ui-rune/src/view/files_surface.rs"
RUST_SIDE_CHAT = "rust/crates/t3-ui-rune/src/view/side_chat.rs"
RUST_SECRETS = "rust/crates/t3-ui-rune/src/view/settings/secrets.rs"
RUST_SCRIPT = "rust/crates/t3-ui-rune/src/view/project_script.rs"
RUST_FILES_MODEL = "rust/crates/t3-client-runtime/src/project_files.rs"
RUST_PARTS = "rust/crates/t3-ui-rune/src/view/parts.rs"
RUST_COMPOSER = "rust/crates/t3-ui-rune/src/view/composer.rs"
RUST_TIMELINE = "rust/crates/t3-ui-rune/src/view/timeline.rs"
RUST_WORKSPACE = "rust/crates/t3-ui-rune/src/view/workspace.rs"
RUST_OVERLAYS = "rust/crates/t3-ui-rune/src/view/overlays.rs"
RUST_LIVE = "rust/crates/t3-ui-rune/src/view/settings/live.rs"
RUST_PROVIDERS = "rust/crates/t3-ui-rune/src/view/settings/providers.rs"
RUST_SECTIONS = "rust/crates/t3-ui-rune/src/view/settings/sections.rs"
RUST_APPEARANCE = "rust/crates/t3-ui-rune/src/view/settings/appearance.rs"
RUST_USAGE = "rust/crates/t3-ui-rune/src/view/usage_modal.rs"
RUST_LIB = "rust/crates/t3-ui-rune/src/lib.rs"
RUST_STORE = "rust/crates/t3-client-runtime/src/store.rs"
RUST_BUILD_SH = "rust/scripts/build-macos-app.sh"

WEB = "apps/web/src"
WEB_COMPONENTS = f"{WEB}/components"

# Gaps the native client tracks on purpose. Strict: a listed gap that no longer fails is stale.
# Each entry names the Wave 13 Ola B lane that closes it; when the lane lands, the check turns
# into PASS and the dead-gap detector forces the entry out until EXPECTED_GAPS is empty again.
EXPECTED_GAPS: dict[str, str] = {
    "trademark/r3-branding": "Wave 13 Ola B lane L0: build-macos-app.sh must ship R3.app with a "
    "non-T3 bundle ID (dev.omaralex.r3) and the R3 icon (no assets/nightly/ fallback), and "
    "t3-ui-rune must title its window R3 (lib.rs), mark the sidebar wordmark R3 and carry a "
    "prominent unofficial attribution in Settings → About.",
    "ui/typography-global-scaling": "Wave 13 Ola B lane L1: palette.ui(...) must scale the type "
    "in timeline.rs, composer.rs, sidebar.rs and inspector.rs, and the settings must wire "
    "fontFamilySans / fontFamilyCode like Nightly's TypographySettings.",
    "behavior/notice-auto-dismiss": "Wave 13 Ola B lane L3: Notice needs an expiry (expires_at_ms) "
    "and App must expire due notices, like Nightly's dismissAfterVisibleMs toasts.",
    "ui/global-tooltips": "Wave 13 Ola B lane L3: a visual hover tooltip layer (parts::tooltip) "
    "must serve the composer and timeline, not only .label(...) accessibility strings.",
    "ui/scroll-to-end-centered": "Wave 13 Ola B lane L3: the Scroll to end pill must center over "
    "the chat lane (lane_gutter), not the raw full-frame pin.",
    "ui/sidebar-draft-indicator": "Wave 13 Ola B lane L4: sidebar rows must render the unsent "
    "draft SquarePen indicator and draft surface styling (SidebarThreadRow draftSurfaceClassName).",
    "ui/new-thread-project-picker": "Wave 13 Ola B lane L4: New thread must open the project "
    "picker (Overlay::NewThread) like Nightly's draft hero, not start a thread in the active "
    "project immediately.",
    "settings/projects-parity": "Wave 13 Ola B lane L5a: Settings → Projects must grow Import "
    "projects, the environment scope selector, an Actions section, project monograms and a "
    "per-project detail drill-down.",
    "settings/scheduled-tasks-parity": "Wave 13 Ola B lane L5a: Settings → Scheduled tasks must "
    "list the server's scheduled tasks (scheduledTasks), not a permanent empty state.",
    "settings/providers-parity": "Wave 13 Ola B lane L5b: Settings → Providers must grow the "
    "Advanced section next to Setup, auth controls and Usage providers.",
    "usage/limits-pooled-parity": "Wave 13 Ola B lane L6: Usage → Limits must decode "
    "usageLimitSources, render pooled accounts (AccountChip), the environment selector and "
    "price overrides, like UsageLimits/UsageLimitsPooled/UsagePriceOverrides.",
    "behavior/linked-thread-pane": "Wave 13 Ola B lane L6: clicking a remote subagent must open "
    "the linked thread view (peer link subscription), not only the 'Thread on another machine' "
    "toast (LinkedThreadPane).",
    "ui/timeline-html-render": "Wave 13 Ola B lane L6: timeline.rs must render html_render items "
    "inline (HtmlRenderFrame counterpart), not drop them.",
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
    ("surface-files:Explorer and reads", f"{WEB_COMPONENTS}/files/FileBrowserPanel.tsx",
     ["Search files", "Refresh files", "Expand all folders"], RUST_FILES,
     ['"Search files"', '"Refresh files"', '"Expand all folders"', "UtilityRequest::ProjectEntries",
      "UtilityRequest::ReadProjectFile", "line_spans(lang"]),
    ("surface-files:RPCs", "packages/contracts/src/rpc.ts",
     ['"projects.listEntries"', '"projects.readFile"'], RUST_FILES_MODEL,
     ['"projects.listEntries"', '"projects.readFile"', '"binary_file"']),
    ("surface-side-chat:Pane", f"{WEB_COMPONENTS}/chat/SideThreadPane.tsx",
     ["Delete side chat", "Close side chat", "This side chat was deleted."], RUST_SIDE_CHAT,
     ['"Delete side chat"', '"Close side chat"', '"This side chat was deleted."',
      "timeline::thread_rows"]),
    ("surface-side-chat:Fork", "packages/client-runtime/src/operations/commands.ts",
     ['sourcePoint: { type: \"latest_stable\" }', "sideChat: true"], RUST_APP,
     ["UiCommand::ForkSideChat", "side_chat: Option<crate::view::side_chat::SideChat>"]),
    ("right-panel:Per-thread state", f"{WEB}/rightPanelStore.ts",
     ["byThreadKey: Record<string, ThreadRightPanelState>"], RUST_APP,
     ["right_panels: HashMap<String, RightPanel>", "fn switch_right_panel(",
      "self.switch_right_panel(Some(thread_id));"]),
    ("settings:Secrets page", f"{WEB_COMPONENTS}/settings/SecretsSettings.tsx",
     ["No secret providers configured.", "Add provider", "RedactedSensitiveText"], RUST_SECRETS,
     ['"No secret providers configured."', '"Add provider"', "redacted_placeholder(value)",
      '"Remove provider"']),
    ("chat-details:Add project script dialog", f"{WEB_COMPONENTS}/projectScriptEditor.tsx",
     ["Add Action", "Save action", "Run automatically on worktree creation"], RUST_SCRIPT,
     ['"Add Action"', '"Save action"', '"Run automatically on worktree creation"',
      "UiCommand::SaveSettings"]),
]

# (check, Rust file, patterns): none may match. The surfaces and dialogs above must not fall back
# to the stubs they replaced.
STUB_CHECKS = [
    ("surface-files:No stub", RUST_SURFACES,
     [r"Surface::Files\s*=>\s*unavailable\(", r"Browse this checkout's files in your editor"]),
    ("surface-side-chat:No stub", RUST_SURFACES,
     [r"Surface::SideChat\s*=>\s*unavailable\(", r"from the web or desktop app"]),
    ("chat-details:No script stub", RUST_APP,
     [r"no script editor yet", r"Add project scripts from the T3 Code web or desktop app"]),
]

# Content-level parity: (check, [(Nightly file, [markers])], [(Rust file, [markers])]). Every
# marker on both sides must appear; these read real implementations, not just enum names.
DEEP_MARKER_CHECKS = [
    ("behavior/notice-auto-dismiss",
     [(f"{WEB_COMPONENTS}/ui/toast.tsx", ["dismissAfterVisibleMs"])],
     [(RUST_STORE, ["expires_at_ms"]), (RUST_APP, ["fn expire_notices"])]),
    ("behavior/linked-thread-pane",
     [(f"{WEB_COMPONENTS}/chat/LinkedThreadPane.tsx", ["ReadOnlyThreadTimeline", "Read-only"])],
     [(RUST_APP, ["OpenLinkedThread", '"linked-thread/"'])]),
    ("ui/global-tooltips",
     [(f"{WEB_COMPONENTS}/ui/tooltip.tsx", ["TooltipVariant"])],
     [(RUST_PARTS, ["pub fn tooltip"]), (RUST_COMPOSER, ["parts::tooltip"]),
      (RUST_TIMELINE, ["parts::tooltip"])]),
    ("ui/sidebar-draft-indicator",
     [(f"{WEB_COMPONENTS}/sidebar/SidebarThreadRow.tsx",
       ["draftSurfaceClassName", "sidebar-draft-indicator-"])],
     [(RUST_SIDEBAR, ['"sidebar/draft-indicator"']),
      (RUST_SIDEBAR_MODEL, ["has_unsent_draft"])]),
    ("ui/typography-global-scaling",
     [(f"{WEB_COMPONENTS}/settings/TypographySettings.tsx",
       ["fontFamilySans", "fontFamilyCode"])],
     [(RUST_TIMELINE, ["palette.ui("]), (RUST_COMPOSER, ["palette.ui("]),
      (RUST_SIDEBAR, ["palette.ui("]), (RUST_INSPECTOR, ["palette.ui("]),
      (RUST_APPEARANCE, ["fontFamilySans", "fontFamilyCode"])]),
    ("ui/new-thread-project-picker",
     [(f"{WEB_COMPONENTS}/chat/DraftHeroProjectHeading.tsx",
       ["What should we build in"])],
     [(RUST_APP, ["Overlay::NewThread"]), (RUST_OVERLAYS, ['"new-thread/picker"'])]),
    ("ui/timeline-html-render",
     [(f"{WEB_COMPONENTS}/chat/HtmlRenderFrame.tsx", ["htmlRenderFrameHeight"])],
     [(RUST_TIMELINE, ['"html_render"'])]),
    ("settings/projects-parity",
     [(f"{WEB_COMPONENTS}/settings/ProjectsSettings.tsx",
       ["Import projects and their threads"])],
     [(RUST_LIVE, ['"Import projects"', '"All environments"', '"Actions"',
                   "fn project_monogram", "fn project_detail"])]),
    ("settings/providers-parity",
     [(f"{WEB_COMPONENTS}/settings/ProviderSettingsPanel.tsx", ["Advanced"]),
      (f"{WEB_COMPONENTS}/settings/UsageProviderSettings.tsx", ["UsageProviderSettings"])],
     [(RUST_PROVIDERS, ['"Advanced"', '"Usage providers"'])]),
    ("usage/limits-pooled-parity",
     [(f"{WEB_COMPONENTS}/usage/UsageLimits.tsx", ["usageLimitSources"]),
      (f"{WEB_COMPONENTS}/usage/UsageLimitsPooled.tsx", ["AccountChip"]),
      (f"{WEB_COMPONENTS}/usage/UsagePage.tsx",
       ["UsagePriceOverrides", "UsageAccessQuestion", "UsageModelDialog"])],
     [(RUST_USAGE, ['"usage/limits/environment"', '"usage/limits/pooled"',
                    '"usage/limits/price"'])]),
    ("settings/scheduled-tasks-parity",
     [(f"{WEB_COMPONENTS}/settings/ScheduledTasksSettings.tsx", ["scheduledTasksLive"])],
     [(RUST_LIVE, ['"scheduledTasks"'])]),
]

# trademark/r3-branding: the build script and app chrome must carry R3, never the T3 marks.
TRADEMARK_POSITIVES = [
    (RUST_BUILD_SH, ["R3.app", "dev.omaralex.r3"]),
    (RUST_LIB, ['AppSpec::new("R3"']),
    (RUST_SIDEBAR, ['text("R3")']),
    (RUST_LIVE, ["unofficial"]),
]
TRADEMARK_ABSENT = [
    (RUST_BUILD_SH, [r"T3 Code\.app", r"codes\.t3\.", r"assets/nightly/"]),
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


def stubs(repo: Path) -> list[Result]:
    results = []
    for check, rust_file, patterns in STUB_CHECKS:
        rust = read(repo, rust_file)
        problems = [f"{rust_file} still matches `{pattern}`"
                    for pattern in patterns if re.search(pattern, rust)]
        results.append(Result(check, problems))
    return results


def deep(nightly: Path, repo: Path) -> list[Result]:
    """Content-level parity: markers in both the Nightly component and the Rust implementation."""
    results = []
    for check, web_pairs, rust_pairs in DEEP_MARKER_CHECKS:
        problems = []
        for web_file, web_markers in web_pairs:
            web = read(nightly, web_file)
            problems += [f"Nightly's {web_file} no longer has `{marker}`"
                         for marker in web_markers if marker not in web]
        for rust_file, rust_markers in rust_pairs:
            rust = read(repo, rust_file)
            problems += [f"{rust_file} lacks `{marker}`"
                         for marker in rust_markers if marker not in rust]
        results.append(Result(check, problems))
    results.append(scroll_to_end_centered(repo))
    results.append(trademark(repo))
    return results


def scroll_to_end_centered(repo: Path) -> Result:
    """The Scroll to end pill centers over the chat lane, not the raw full frame."""
    workspace = read(repo, RUST_WORKSPACE)
    lane = block(workspace, '"timeline/scroll-to-end/lane"', re.compile(r"^fn ", re.M),
                 RUST_WORKSPACE)
    problems = [] if "lane_gutter(" in lane else [
        f"{RUST_WORKSPACE}: scroll-to-end pins to the full frame; center it over the chat "
        "column (lane_gutter) like Nightly's ScrollToEndButton"
    ]
    return Result("ui/scroll-to-end-centered", problems)


def trademark(repo: Path) -> Result:
    """The app must brand itself R3 and leave no T3 Code mark behind."""
    problems = []
    for rust_file, markers in TRADEMARK_POSITIVES:
        rust = read(repo, rust_file)
        problems += [f"{rust_file} lacks `{marker}` (T3 branding still shipped)"
                     for marker in markers if marker not in rust]
    for rust_file, patterns in TRADEMARK_ABSENT:
        rust = read(repo, rust_file)
        problems += [f"{rust_file} still matches `{pattern}` (trademark)"
                     for pattern in patterns if re.search(pattern, rust)]
    return Result("trademark/r3-branding", problems)


def audit(repo: Path, nightly: Path, out=sys.stdout) -> int:
    if not (nightly / WEB).is_dir():
        print(f"SKIP: no {WEB} under {nightly}", file=out)
        return 0
    try:
        results = (surfaces(nightly, repo) + settings_nav(nightly, repo)
                   + markers(nightly, repo) + stubs(repo) + deep(nightly, repo))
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


# Every Rust source the audit reads; the self-tests copy exactly these into a scratch tree.
AUDITED_FILES = sorted({
    RUST_APP, RUST_SURFACES, RUST_SETTINGS, RUST_INSPECTOR, RUST_SIDEBAR, RUST_SIDEBAR_MODEL,
    RUST_VIEW_MODEL, RUST_FILES, RUST_SIDE_CHAT, RUST_SECRETS, RUST_SCRIPT, RUST_FILES_MODEL,
    RUST_PARTS, RUST_COMPOSER, RUST_TIMELINE, RUST_WORKSPACE, RUST_OVERLAYS, RUST_LIVE,
    RUST_PROVIDERS, RUST_SECTIONS, RUST_APPEARANCE, RUST_USAGE, RUST_LIB, RUST_STORE, RUST_BUILD_SH,
})


def self_test(repo: Path, nightly: Path) -> int:
    """The audit passes on a copy of the Rust sources and fails on each planted drift.

    A case is (name, [(file, find, replace)], expected exit, expected output substrings).
    The `*-flip` cases plant the marker a tracked gap check wants and prove the check turns
    into a stale-gap failure, so a lane that lands cannot keep its EXPECTED_GAPS entry.
    """
    def plant(*pairs: tuple[str, str, str]) -> list[tuple[str, str, str]]:
        return list(pairs)

    gap_names = [check for check, _, _ in DEEP_MARKER_CHECKS] + [
        "ui/scroll-to-end-centered", "trademark/r3-branding"]
    cases = [
        ("unmodified", plant(), 0, [f"GAP  {name}" for name in gap_names]),
        ("surfaces", plant((RUST_APP, 'Self::SideChat => "Side chat",\n', "")), 1,
         ["FAIL surfaces"]),
        ("chat-details", plant((RUST_INSPECTOR, '"Previous agents"', '"Earlier agents"')), 1,
         ["FAIL chat-details:Previous agents"]),
        ("settings-nav", plant((RUST_SETTINGS, 'Self::Archive => "archived",\n', "")), 1,
         ["FAIL settings-nav:/settings/archived"]),
        ("secrets-nav", plant((RUST_SETTINGS, 'Self::Secrets => "secrets",\n', "")), 1,
         ["FAIL settings-nav:/settings/secrets"]),
        ("files-stub", plant((RUST_SURFACES,
                              "Surface::Files => files_surface::surface(app, palette, width),",
                              'Surface::Files => unavailable(surface, "Soon.", palette),')), 1,
         ["FAIL surface-files:No stub"]),
        ("side-chat-stub", plant((RUST_SURFACES, "_ => side_chat::surface(app, palette),",
                                  '_ => unavailable(surface, "Ask from the web or desktop app.", '
                                  'palette),')), 1,
         ["FAIL surface-side-chat:No stub"]),
        ("global-pane", plant((RUST_APP, "right_panels: HashMap<String, RightPanel>,",
                               "right_panel_by_thread: (),")), 1,
         ["FAIL right-panel:Per-thread state"]),
        ("script-stub", plant((RUST_APP, "crate::view::project_script::open(self, None);",
                               'push_notice("this client has no script editor yet");')), 1,
         ["FAIL chat-details:No script stub"]),
        ("secrets-page", plant((RUST_SECRETS, '"No secret providers configured."',
                                '"Nothing here."')), 1,
         ["FAIL settings:Secrets page"]),
        # Each tracked gap, planted whole: the check must pass and demand its entry go.
        ("notice-flip", plant(
            (RUST_STORE, "pub struct Notice {",
             "pub struct Notice {\n    pub expires_at_ms: Option<u64>,"),
            (RUST_APP, "/// Hides the notice on screen.",
             "fn expire_notices(&mut self) {}\n\n    /// Hides the notice on screen.")), 1,
         ["FAIL stale-gap:behavior/notice-auto-dismiss"]),
        ("linked-thread-flip", plant(
            (RUST_APP, "pub fn new_thread(&mut self) {",
             '// OpenLinkedThread "linked-thread/"\npub fn new_thread(&mut self) {')), 1,
         ["FAIL stale-gap:behavior/linked-thread-pane"]),
        ("tooltips-flip", plant(
            (RUST_PARTS, "pub fn glyph_button(", "// pub fn tooltip\npub fn glyph_button("),
            (RUST_COMPOSER, "fn send_button(", "// parts::tooltip\nfn send_button("),
            (RUST_TIMELINE, "fn palette_key(", "// parts::tooltip\nfn palette_key(")), 1,
         ["FAIL stale-gap:ui/global-tooltips"]),
        ("scroll-flip", plant(
            (RUST_WORKSPACE, ".pin(Some(0.0), None, Some(0.0), Some(10.0))",
             ".pin(Some(lane_gutter(app.canvas.get().0, palette.tuning.chat_max_width_pt, "
             "lane)), None, Some(0.0), Some(10.0))")), 1,
         ["FAIL stale-gap:ui/scroll-to-end-centered"]),
        ("draft-flip", plant(
            (RUST_SIDEBAR, 'text("T3")', 'text("T3") // "sidebar/draft-indicator"'),
            (RUST_SIDEBAR_MODEL, "pub struct SnoozePreset {",
             "// has_unsent_draft\npub struct SnoozePreset {")), 1,
         ["FAIL stale-gap:ui/sidebar-draft-indicator"]),
        ("typography-flip", plant(
            (RUST_TIMELINE, "fn palette_key(", "// palette.ui(\nfn palette_key("),
            (RUST_COMPOSER, "fn send_button(", "// palette.ui(\nfn send_button("),
            (RUST_SIDEBAR, 'text("T3")', 'text("T3") // palette.ui('),
            (RUST_INSPECTOR, "fn hover_surface(", "// palette.ui(\nfn hover_surface("),
            (RUST_APPEARANCE, "pub static FONT_SIZES:",
             "// fontFamilySans fontFamilyCode\npub static FONT_SIZES:")), 1,
         ["FAIL stale-gap:ui/typography-global-scaling"]),
        ("new-thread-flip", plant(
            (RUST_APP, "pub fn new_thread(&mut self) {",
             "// Overlay::NewThread\npub fn new_thread(&mut self) {"),
            (RUST_OVERLAYS, "fn action_glyph(", '// "new-thread/picker"\nfn action_glyph(')), 1,
         ["FAIL stale-gap:ui/new-thread-project-picker"]),
        ("html-render-flip", plant(
            (RUST_TIMELINE, "fn palette_key(", '// "html_render"\nfn palette_key(')), 1,
         ["FAIL stale-gap:ui/timeline-html-render"]),
        ("projects-flip", plant(
            (RUST_LIVE, "pub fn scheduled_tasks(",
             '// "Import projects" "All environments" "Actions" '
             "fn project_monogram fn project_detail\npub fn scheduled_tasks(")), 1,
         ["FAIL stale-gap:settings/projects-parity"]),
        ("scheduled-flip", plant(
            (RUST_LIVE, "pub fn about(", '// "scheduledTasks"\npub fn about(')), 1,
         ["FAIL stale-gap:settings/scheduled-tasks-parity"]),
        ("providers-flip", plant(
            (RUST_PROVIDERS, "fn usage_providers(", '// "Advanced"\nfn usage_providers(')), 1,
         ["FAIL stale-gap:settings/providers-parity"]),
        ("usage-flip", plant(
            (RUST_USAGE, "fn limits_view(",
             '// "usage/limits/environment" "usage/limits/pooled" "usage/limits/price"\n'
             "fn limits_view(")), 1,
         ["FAIL stale-gap:usage/limits-pooled-parity"]),
        ("trademark-flip", plant(
            (RUST_BUILD_SH, "T3 Code.app", "R3.app"),
            (RUST_BUILD_SH, "codes.t3.rune", "dev.omaralex.r3"),
            (RUST_BUILD_SH, 'ICON_PNG="$ROOT/assets/nightly/nightly-macos-1024.png"',
             'ICON_PNG="$ROOT/rust/assets/rust-macos-1024.png"'),
            (RUST_LIB, 'AppSpec::new("T3 Code"', 'AppSpec::new("R3"'),
            (RUST_SIDEBAR, 'text("T3")', 'text("R3")'),
            (RUST_LIVE, "pub fn scheduled_tasks(", "// unofficial\npub fn scheduled_tasks(")), 1,
         ["FAIL stale-gap:trademark/r3-branding"]),
    ]

    class Sink:
        def __init__(self) -> None:
            self.text = ""

        def write(self, text: str) -> None:
            self.text += text

    for name, mutations, expected_code, expected_texts in cases:
        with tempfile.TemporaryDirectory(prefix="nightly-audit-") as scratch:
            root = Path(scratch)
            for relative in AUDITED_FILES:
                (root / relative).parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(repo / relative, root / relative)
            for target, find, replace in mutations:
                path = root / target
                text = path.read_text(encoding="utf-8")
                if find not in text:
                    print(f"self-test: case {name}: `{find.strip()}` is not in {target}")
                    return 1
                path.write_text(text.replace(find, replace), encoding="utf-8")
            sink = Sink()
            code = audit(root, nightly, out=sink)
        if code != expected_code or any(text not in sink.text for text in expected_texts):
            print(f"self-test: case {name} did not behave as expected "
                  f"(exit {code}, wanted {expected_code}; missing {expected_texts}):\n"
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