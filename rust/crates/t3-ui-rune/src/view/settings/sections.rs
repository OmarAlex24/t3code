//! The settings pages made of plain settings rows (`SettingsPanels.tsx`, `IntegrationsSettings`,
//! `VoiceSettingsPanel`, `SnapShotSettings`, `LabsSettingsPanel`, `WorktreesSettings` and
//! `SourceControlSettings`), each row saving the moment it changes. Rows kept on the server wait
//! for its settings; the rest work offline.

use rune::{El, Tx};
use rune_kit::TextInput;
use serde_json::{Value, json};

use super::controls::{
    Control, Setting, group, grouped, highlighted, page, row_with, rows, server_pending,
    setting_row,
};
use super::state::Scope;
use crate::app::{App, Panel};
use crate::theme::Palette;
use crate::view::parts::toggle_switch;
use crate::view::{ButtonLook, MAC};

const fn device(
    id: &'static str,
    key: &'static str,
    title: &'static str,
    description: &'static str,
    control: Control,
) -> Setting {
    Setting {
        id,
        key,
        title,
        description,
        scope: Scope::Device,
        control,
    }
}

const fn server(
    id: &'static str,
    key: &'static str,
    title: &'static str,
    description: &'static str,
    control: Control,
) -> Setting {
    Setting {
        id,
        key,
        title,
        description,
        scope: Scope::Server,
        control,
    }
}

/// `sendShortcut`'s choices, with this platform's primary modifier.
const SEND_SHORTCUTS: [(&str, &str); 3] = [
    ("enter", "Enter"),
    (
        "mod-enter-multiline",
        if MAC {
            "⌘ + Enter for multiline prompts"
        } else {
            "Ctrl + Enter for multiline prompts"
        },
    ),
    (
        "mod-enter",
        if MAC {
            "⌘ + Enter always"
        } else {
            "Ctrl + Enter always"
        },
    ),
];

/// Chat → Composer.
pub static COMPOSER: [Setting; 3] = [
    device(
        "composer-rich-text",
        "composerRichTextEnabled",
        "Rich text composer",
        "Show formatted Markdown as you type.",
        Control::Switch(true),
    ),
    device(
        "send-shortcut",
        "sendShortcut",
        "Send shortcut",
        "Choose when Enter sends a prompt or inserts a new line",
        Control::Select("enter", &SEND_SHORTCUTS, 256.0),
    ),
    device(
        "skills-in-slash-menu",
        "showSkillsInSlashMenu",
        "Show skills in slash menu",
        "Also include skills in the / command menu. Skills always appear when you type $.",
        Control::Switch(true),
    ),
];

/// Chat → Follow-ups, side chats, activity and the screen reader.
pub static CHAT: [Setting; 5] = [
    device(
        "follow-up-behavior",
        "followUpBehavior",
        "Follow-up behavior",
        if MAC {
            "Queue follow-ups while the agent runs or steer the current run. Press ⌘ + Enter to \
             do the opposite for one message."
        } else {
            "Queue follow-ups while the agent runs or steer the current run. Press Ctrl + Enter \
             to do the opposite for one message."
        },
        Control::Select("steer", &[("queue", "Queue"), ("steer", "Steer")], 160.0),
    ),
    device(
        "side-thread-open-target",
        "sideThreadOpenTarget",
        "Open subagents and side chats in",
        if MAC {
            "Where a click opens a subagent, a side chat, or a thread on a linked environment. \
             ⌘-click or middle-click opens it in the main view instead."
        } else {
            "Where a click opens a subagent, a side chat, or a thread on a linked environment. \
             Ctrl-click or middle-click opens it in the main view instead."
        },
        Control::Select(
            "panel",
            &[("panel", "Side panel"), ("main", "Main view")],
            140.0,
        ),
    ),
    device(
        "tool-call-visibility",
        "toolCallVisibility",
        "Tool calls in chat",
        "Hide the commands, edits, and searches agents run. Hide successful keeps failures. Zen \
         shows only final answers. Approvals, questions, and errors always show.",
        Control::Select(
            "showAll",
            &[
                ("showAll", "Show all"),
                ("hideSuccessful", "Hide successful"),
                ("hideAll", "Hide all"),
                ("zen", "Zen"),
            ],
            160.0,
        ),
    ),
    device(
        "screen-reader-announcements",
        "screenReaderAnnouncements",
        "Screen reader announcements",
        "What a screen reader hears from the open thread: a turn starting, needing you, and \
         ending. Status and messages adds what the agent writes before its last message. \
         Everything adds each step.",
        Control::Select(
            "status",
            &[
                ("status", "Status only"),
                ("messages", "Status and messages"),
                ("everything", "Everything"),
            ],
            192.0,
        ),
    ),
    device(
        "screen-reader-window-title",
        "screenReaderWindowTitle",
        "Screen reader window title",
        "Start the window title with the thread's status, like Needs approval, and its name, so \
         screen readers read them first when you switch apps. Taskbars, shared screens, and time \
         trackers see it too.",
        Control::Switch(false),
    ),
];

/// Chat → New threads, on the server.
pub static NEW_THREADS: [Setting; 3] = [
    server(
        "default-permissions",
        "defaultRuntimeMode",
        "Default runtime mode",
        "Default permissions for new threads. Projects can override them.",
        Control::Select(
            "full-access",
            &[
                ("approval-required", "Supervised"),
                ("auto-accept-edits", "Auto-accept edits"),
                ("auto", "Auto"),
                ("full-access", "Full access"),
            ],
            176.0,
        ),
    ),
    server(
        "response-streaming",
        "responseStreamingMode",
        "Response streaming",
        "Each paragraph or code block appears as soon as it is complete.",
        Control::Select(
            "paragraph",
            &[
                ("turn", "Wait for the full response"),
                ("paragraph", "Show finished paragraphs"),
            ],
            224.0,
        ),
    ),
    server(
        "keep-awake-while-agents-work",
        "keepAwakeWhileAgentsWork",
        "Keep awake while agents work",
        "Stop the computer from going to sleep while agents are working, and let it sleep once \
         they finish. Closing a laptop lid still puts it to sleep.",
        Control::Switch(true),
    ),
];

/// Diffs & pull requests → Diffs.
pub static DIFFS: [Setting; 5] = [
    device(
        "diff-color-scheme",
        "diffColorScheme",
        "Diff colors",
        "Choose colors for additions and deletions, including change counts.",
        Control::Select(
            "red-green",
            &[
                ("red-green", "Red & green (default)"),
                ("blue-orange", "Blue & orange"),
            ],
            192.0,
        ),
    ),
    device(
        "diff-layout",
        "diffLayout",
        "Diff layout",
        "Show diffs stacked or side by side. The toggle in the diff toolbar changes this too.",
        Control::Select(
            "stacked",
            &[("stacked", "Stacked"), ("split", "Split")],
            160.0,
        ),
    ),
    device(
        "hide-whitespace-changes",
        "diffIgnoreWhitespace",
        "Hide whitespace changes",
        "Set whether the diff panel ignores whitespace-only edits by default.",
        Control::Switch(true),
    ),
    device(
        "default-diff-file-state",
        "diffFilesCollapsed",
        "Default diff file state",
        "Start with files expanded or collapsed when opening diffs or a pull request's Code tab.",
        Control::Flag(
            true,
            &[("expanded", "Expanded"), ("collapsed", "Collapsed")],
            160.0,
        ),
    ),
    device(
        "word-wrap",
        "wordWrap",
        "Word wrap",
        "Wrap long lines in code blocks, diffs, and file previews by default.",
        Control::Switch(true),
    ),
];

/// Diffs & pull requests → Pull requests.
pub static PULL_REQUESTS: [Setting; 2] = [
    device(
        "proactive-panels",
        "proactivePanelsEnabled",
        "Open pull requests and changes panels proactively",
        "Open linked pull requests first. Otherwise, open Changes for edits to at least 3 files \
         or 50 lines.",
        Control::Switch(false),
    ),
    device(
        "pull-request-links-open-in-app",
        "pullRequestLinksOpenInApp",
        "Open pull requests in T3 Code",
        "Clicking a pull request link opens it in T3 Code. Turn off to open pull request links \
         like any other link, on your git host.",
        Control::Switch(true),
    ),
];

/// Diffs & pull requests → settling, on the server.
pub static AUTO_SETTLE_ON_MERGE: [Setting; 1] = [server(
    "auto-settle-merged-threads",
    "sidebarAutoSettleOnMerge",
    "Auto-settle merged threads",
    "Settle a thread when its pull request merges. Closed pull requests still settle \
     automatically.",
    Control::Switch(true),
)];

/// Voice.
pub static VOICE: [Setting; 5] = [
    device(
        "dictation-shortcut-mode",
        "voiceShortcutMode",
        "Dictation shortcut",
        "Tap to toggle, hold to talk.",
        Control::Select(
            "auto",
            &[("auto", "Auto"), ("hold", "Hold"), ("toggle", "Toggle")],
            128.0,
        ),
    ),
    device(
        "speech-translate",
        "speechTranslateToEnglish",
        "Translate to English",
        "Speak any language and get English text.",
        Control::Switch(false),
    ),
    device(
        "speech-silence-filtering",
        "speechSilenceFiltering",
        "Silence filtering",
        "Skip silence and background noise before transcribing.",
        Control::Switch(true),
    ),
    device(
        "remove-filler-words",
        "speechRemoveFillerWords",
        "Remove filler words",
        "Drop “um” and “uh” from transcripts.",
        Control::Switch(true),
    ),
    device(
        "speech-streaming",
        "speechStreaming",
        "Streaming transcription",
        "Transcribe while recording. Turn off to transcribe after stopping, which may help when \
         live transcription falls behind.",
        Control::Switch(true),
    ),
];

/// SnapShots.
pub static SNAPSHOTS: [Setting; 5] = [
    device(
        "snap-shot-enabled",
        "snapShotEnabled",
        "SnapShots",
        "Press both Shift keys to capture the window you're in and attach it to your draft.",
        Control::Switch(false),
    ),
    device(
        "snap-shot-accessibility",
        "snapShotIncludeAccessibility",
        "Include app text",
        "Include text and controls when the app makes them available.",
        Control::Switch(true),
    ),
    device(
        "snap-shot-sound",
        "snapShotPlaySound",
        "Capture sound",
        "Play a sound when capture starts.",
        Control::Switch(true),
    ),
    device(
        "snap-shot-flash",
        "snapShotFlash",
        "Capture flash",
        "Show a gentle cue on the captured window.",
        Control::Switch(true),
    ),
    device(
        "snap-shot-animations",
        "snapShotAnimations",
        "Capture animations",
        "Animate captured windows into your draft.",
        Control::Switch(true),
    ),
];

/// Threads → Usage limits, on the server.
pub static USAGE_LIMITS: [Setting; 2] = [
    server(
        "auto-resume-limited-threads",
        "autoResumeLimitedThreads",
        "Resume after usage limits",
        "Automatically resume threads when their usage limits reset. You can cancel auto-resume \
         in each thread.",
        Control::Switch(false),
    ),
    server(
        "snooze-limited-threads",
        "snoozeLimitedThreads",
        "Snooze until limits reset",
        "Snooze threads until their usage limits reset. Enable auto-resume to continue the agent \
         after the reset.",
        Control::Switch(false),
    ),
];

/// Threads → Auto-settle's keep switch, on the server.
pub static KEEP_WITH_PR: Setting = server(
    "keep-threads-with-pull-requests",
    "sidebarAutoSettleKeepPullRequests",
    "Keep threads with a PR",
    "Inactivity does not settle threads with a pull request. Merge and close still do.",
    Control::Switch(false),
);

/// Threads → New projects' clone layout, on the server.
pub static GHQ_LAYOUT: Setting = server(
    "ghq-clone-layout",
    "ghqCloneLayout",
    "Clone into host folders",
    "Clones go to github.com/owner/repo under the folder above, like ghq.",
    Control::Switch(false),
);

/// `IDLE_COMPACTION_MODES`.
const IDLE_COMPACTION: [(&str, &str); 3] = [
    ("onReturn", "When you return"),
    ("beforeCacheExpires", "Before the cache expires (beta)"),
    ("off", "Never"),
];

/// Threads → Compact idle threads, on the server.
pub static COMPACT_IDLE: Setting = server(
    "compact-idle-threads",
    "idleCompaction",
    "Compact idle threads",
    "When to compact an idle Claude thread over 200,000 tokens: after you return, just before \
     its prompt cache expires, or never. Each Claude provider can override this.",
    Control::Select("onReturn", &IDLE_COMPACTION, 240.0),
);

/// Browser → Agent access.
pub static BROWSER_AGENTS: [Setting; 2] = [
    server(
        "agent-browser-access",
        "enableAgentBrowserAccess",
        "Agent browser access",
        "Allow agents to use the shared browser. Projects can override it.",
        Control::Switch(true),
    ),
    device(
        "browser-auto-show-floating-preview",
        "browserAutoShowFloatingPreview",
        "Auto-show floating preview",
        "Show the floating preview when an agent opens a browser or device unless the agent says \
         otherwise, and when you close the right panel.",
        Control::Switch(true),
    ),
];

/// Browser → Browsing.
pub static BROWSING: [Setting; 3] = [
    device(
        "browser-link-target",
        "browserLinkTarget",
        "Open links in",
        if MAC {
            "Where links in the chat and terminal open. Hold ⌘ or Ctrl while clicking a link to \
             open it in your default browser either way."
        } else {
            "Where links in the chat and terminal open. Hold Ctrl while clicking a link to open \
             it in your default browser either way."
        },
        Control::Select(
            "system",
            &[("system", "Your default browser"), ("app", "T3 Code")],
            192.0,
        ),
    ),
    device(
        "browser-search-engine",
        "browserSearchEngine",
        "Search engine",
        "What the address bar searches when you type something that isn't a URL.",
        Control::Select(
            "duckduckgo",
            &[
                ("duckduckgo", "DuckDuckGo"),
                ("google", "Google"),
                ("bing", "Bing"),
                ("brave", "Brave Search"),
                ("kagi", "Kagi"),
                ("ecosia", "Ecosia"),
            ],
            176.0,
        ),
    ),
    device(
        "browser-default-appearance",
        "browserDefaultAppearance",
        "Default browser appearance",
        "The color scheme pages are told to prefer. System follows your OS setting.",
        Control::Select(
            "system",
            &[("system", "System"), ("light", "Light"), ("dark", "Dark")],
            140.0,
        ),
    ),
];

/// Browser → Recordings.
pub static RECORDINGS: [Setting; 3] = [
    device(
        "browser-recording-key-presses",
        "browserRecordingShowKeyPresses",
        "Show key presses in recordings",
        "Show pressed keys and shortcuts in new recordings. Password fields are excluded.",
        Control::Switch(false),
    ),
    device(
        "browser-recording-mouse-presses",
        "browserRecordingShowMousePresses",
        "Show mouse presses in recordings",
        "Highlight mouse presses and held buttons in new recordings.",
        Control::Switch(false),
    ),
    device(
        "browser-recording-frame-rate",
        "browserRecordingFrameRate",
        "Browser recording frame rate",
        "Maximum recording rate. 30 fps saves CPU and storage; 60 fps is smoother.",
        Control::Number(30, &[(30, "30 fps"), (60, "60 fps")], 160.0),
    ),
];

/// Devices, on the server.
pub static DEVICES: [Setting; 2] = [
    server(
        "device-hub",
        "enableDeviceSupport",
        "Use devices",
        "Open simulators and emulators in the Device panel.",
        Control::Switch(false),
    ),
    server(
        "agent-device-access",
        "enableAgentDeviceAccess",
        "Agents can use devices",
        "New agent sessions can open and drive these devices.",
        Control::Switch(false),
    ),
];

/// Source control & issues, on the server.
pub static SOURCE_CONTROL: [Setting; 3] = [
    server(
        "pull-request-merge-method",
        "pullRequestMergeMethod",
        "Default merge method",
        "The merge method a pull request's merge button starts on.",
        Control::Select(
            "",
            &[
                ("", "Last selected"),
                ("merge", "Merge"),
                ("squash", "Squash and merge"),
                ("rebase", "Rebase and merge"),
                ("fast-forward", "Fast-forward merge"),
            ],
            192.0,
        ),
    ),
    server(
        "remove-agent-credits-on-merge",
        "removeAgentCreditsOnMerge",
        "Remove agent credits when merging",
        "Remove recognized agent credit lines from merge and squash messages on hosts that \
         support it, keeping human co-authors. Includes auto-merge. Excludes merge queues, stack \
         merges, and existing commits.",
        Control::Switch(false),
    ),
    server(
        "automatic-pull",
        "defaultAutoPull",
        "Automatically pull",
        "Pull the base branch before an agent starts in a project's checkout.",
        Control::Switch(false),
    ),
];

/// Worktrees, on the server.
pub static WORKTREES: [Setting; 3] = [
    server(
        "start-from-origin",
        "newWorktreesStartFromOrigin",
        "Start from remote",
        "Uses the latest commit of the base branch’s tracked remote branch, even if its name \
         differs. Otherwise uses the same-named branch on origin. Uses your local branch if that \
         remote branch is missing.",
        Control::Switch(true),
    ),
    server(
        "worktree-submodules",
        "worktreeSubmodules",
        "Submodules",
        "Which submodules a new worktree checks out.",
        Control::Select(
            "",
            &[
                ("", "Default"),
                ("recursive", "Recursive"),
                ("top-level", "Top level only"),
                ("none", "Skip"),
            ],
            160.0,
        ),
    ),
    server(
        "worktree-branch-naming",
        "branchNamingMode",
        "Worktree branch naming",
        "How new worktree branches are named: the prefix and a number, a name generated from the \
         prompt, or your own instructions.",
        Control::Select(
            "static",
            &[
                ("static", "Prefix and number"),
                ("semantic", "From the prompt"),
                ("custom", "Custom instructions"),
            ],
            192.0,
        ),
    ),
];

/// Labs, on this device.
pub static LABS_DEVICE: [Setting; 2] = [
    device(
        "boring-sidebar",
        "boringSidebarEnabled",
        "Boring sidebar (group by project)",
        "Group sidebar threads into project folders. Pinned threads stay on top, and Snoozed and \
         Settled stay below the folders.",
        Control::Switch(false),
    ),
    device(
        "boring-sidebar-multiline",
        "boringSidebarMultilineRows",
        "Two-line folder rows",
        "Show folder threads on two lines: the title, then the items you place on the sidebar \
         thread card in Appearance.",
        Control::Switch(false),
    ),
];

/// Labs, on the server.
pub static LABS_SERVER: [Setting; 5] = [
    server(
        "guest-links",
        "guestSharingEnabled",
        "Guest links",
        "Share a thread with a guest who watches it live in a browser and sends messages you \
         approve. Turning it off stops every guest link.",
        Control::Switch(false),
    ),
    server(
        "linked-environments-beta",
        "linkedEnvironmentsEnabled",
        "Linked environments",
        "Let agents here work on your other machines, and theirs here. Turn it on for each \
         machine, then link them in Environments. While off, nothing new starts over a link; \
         running tasks finish.",
        Control::Switch(false),
    ),
    server(
        "workflows-beta",
        "workflowsEnabled",
        "Workflows",
        "Run multi-step workflows from files in the workflows folder of this server's T3 home. \
         Open them from the command palette. While off, nothing in that folder runs.",
        Control::Switch(false),
    ),
    server(
        "prompt-suggestions-beta",
        "promptSuggestionsEnabled",
        "Suggest next prompt",
        "Show a predicted next message in the empty composer after a Claude or Codex turn. Tab \
         uses it. Each is an extra cached request on your plan.",
        Control::Switch(false),
    ),
    server(
        "mcp-gateway-beta",
        "mcpGatewayEnabled",
        "MCP gateway",
        "Agents reach HTTP MCP servers through T3 Code, which signs them in and keeps the sign-in \
         out of the agent's config. Servers signed in elsewhere sign in again here.",
        Control::Switch(false),
    ),
];

/// Maintenance → Updates, on the server.
pub static PROVIDER_UPDATES: [Setting; 2] = [
    server(
        "provider-update-checks",
        "enableProviderUpdateChecks",
        "Provider update checks",
        "Check installed provider CLIs for newer available versions and fetch model catalog \
         updates. When off, new models may not appear.",
        Control::Switch(true),
    ),
    server(
        "continue-threads-after-server-update",
        "continueThreadsAfterServerUpdate",
        "Continue threads after restarts",
        "Automatically resume interrupted threads after an update, crash, or machine restart.",
        Control::Switch(true),
    ),
];

/// Sharing & access, on the server.
pub static ACCESS: [Setting; 1] = [server(
    "preview-tunnel",
    "enablePreviewTunnel",
    "Preview tunnel",
    "Let paired clients open this machine's local ports, such as a dev server, in their browser \
     panel.",
    Control::Switch(true),
)];

/// Every setting a row edits, for the dropdown menus and the search.
pub fn all() -> impl Iterator<Item = &'static Setting> {
    let lists: [&'static [Setting]; 22] = [
        &COMPOSER,
        &CHAT,
        &NEW_THREADS,
        &DIFFS,
        &PULL_REQUESTS,
        &AUTO_SETTLE_ON_MERGE,
        &VOICE,
        &SNAPSHOTS,
        &USAGE_LIMITS,
        std::slice::from_ref(&KEEP_WITH_PR),
        std::slice::from_ref(&GHQ_LAYOUT),
        std::slice::from_ref(&COMPACT_IDLE),
        &BROWSER_AGENTS,
        &BROWSING,
        &RECORDINGS,
        &DEVICES,
        &SOURCE_CONTROL,
        &WORKTREES,
        &LABS_DEVICE,
        &LABS_SERVER,
        &PROVIDER_UPDATES,
        &ACCESS,
    ];
    lists
        .into_iter()
        .flatten()
        .chain(super::general::SETTINGS.iter().copied())
        .chain(super::appearance::SETTINGS.iter())
}

/// `rows` when the server's settings arrived, else where they would be.
pub fn server_rows(app: &App, settings: &'static [Setting], palette: &Palette) -> El {
    if app.server_settings_ready() {
        group(rows(app, settings, palette), palette)
    } else {
        server_pending(app, palette)
    }
}

fn server_section(title: &str, app: &App, settings: &'static [Setting], palette: &Palette) -> El {
    super::controls::section(title, None, server_rows(app, settings, palette), palette)
}

/// Settings → Chat.
pub fn chat(app: &App, palette: &Palette) -> El {
    let streaming = &NEW_THREADS[1];
    let mut new_threads = Vec::new();
    if app.server_settings_ready() {
        new_threads.push(setting_row(app, &NEW_THREADS[0], palette));
        let turn = streaming.value(app).as_str() == Some("turn");
        new_threads.push(super::controls::setting_row_described(
            app,
            streaming,
            if turn {
                "Text appears once the agent finishes its turn."
            } else {
                "Each paragraph or code block appears as soon as it is complete."
            },
            palette,
        ));
        new_threads.push(setting_row(app, &NEW_THREADS[2], palette));
    }
    let new_threads = if new_threads.is_empty() {
        server_pending(app, palette)
    } else {
        group(new_threads, palette)
    };
    page(vec![
        grouped("Composer", rows(app, &COMPOSER, palette), palette),
        super::controls::section("New threads", None, new_threads, palette),
        grouped("Follow-ups", rows(app, &CHAT[..1], palette), palette),
        grouped(
            "Subagents and side chats",
            rows(app, &CHAT[1..2], palette),
            palette,
        ),
        grouped("Activity", rows(app, &CHAT[2..3], palette), palette),
        grouped("Screen reader", rows(app, &CHAT[3..], palette), palette),
    ])
}

/// Settings → Diffs & pull requests.
pub fn diffs(app: &App, palette: &Palette) -> El {
    let mut pull_requests = rows(app, &PULL_REQUESTS, palette);
    if app.server_settings_ready() {
        pull_requests.extend(rows(app, &AUTO_SETTLE_ON_MERGE, palette));
    }
    page(vec![
        grouped("Diffs", rows(app, &DIFFS, palette), palette),
        grouped("Pull requests", pull_requests, palette),
    ])
}

/// Settings → Voice.
pub fn voice(app: &App, palette: &Palette) -> El {
    page(vec![
        grouped(
            "Input",
            vec![
                row_with(
                    "settings/row/voice-microphone".to_owned(),
                    "Microphone",
                    "Voice input uses the first connected microphone in this list.",
                    Some(super::controls::value_text("System default", palette)),
                    palette,
                ),
                setting_row(app, &VOICE[0], palette),
            ],
            palette,
        ),
        grouped("Transcription", rows(app, &VOICE[1..], palette), palette),
        grouped(
            "Dictionary",
            vec![row_with(
                "settings/row/speech-dictionary".to_owned(),
                "Your dictionary",
                "Names and terms to spell your way, saved on this device.",
                Some(super::controls::value_text("No words yet", palette)),
                palette,
            )],
            palette,
        ),
    ])
}

/// Settings → SnapShots.
pub fn snapshots(app: &App, palette: &Palette) -> El {
    let shortcut = row_with(
        "settings/row/snap-shot-shortcut".to_owned(),
        "Capture shortcut",
        "Press both Shift keys together to capture.",
        Some(crate::view::kbd("Shift + Shift", palette)),
        palette,
    );
    let mut rows = rows(app, &SNAPSHOTS, palette);
    rows.insert(2, shortcut);
    page(vec![grouped("SnapShots", rows, palette)])
}

/// Settings → Threads.
pub fn threads(app: &App, palette: &Palette) -> El {
    if !app.server_settings_ready() {
        return page(vec![super::controls::section(
            "Threads",
            None,
            server_pending(app, palette),
            palette,
        )]);
    }
    page(vec![
        grouped(
            "New projects",
            vec![
                text_field_row(app, &BASE_DIRECTORY, palette),
                setting_row(app, &GHQ_LAYOUT, palette),
            ],
            palette,
        ),
        grouped("Usage limits", rows(app, &USAGE_LIMITS, palette), palette),
        grouped("Auto-settle", auto_settle(app, palette), palette),
        grouped("Idle compaction", vec![compact_idle(app, palette)], palette),
    ])
}

/// A text setting on the server, saved on Enter or when the field loses focus.
#[derive(Debug, Clone, Copy)]
pub struct TextSetting {
    /// Its search id.
    pub id: &'static str,
    /// Its settings key.
    pub key: &'static str,
    /// Its title.
    pub title: &'static str,
    /// What it does.
    pub description: &'static str,
    /// The field's placeholder.
    pub placeholder: &'static str,
    /// The field's width.
    pub width: f32,
}

/// Threads → Add project starts in.
pub static BASE_DIRECTORY: TextSetting = TextSetting {
    id: "add-project-starts-in",
    key: "addProjectBaseDirectory",
    title: "Add project starts in",
    description: "Leave empty to use \"~/\" when the Add Project browser opens.",
    placeholder: "~/",
    width: 240.0,
};

/// Worktrees → branch prefix.
pub static BRANCH_PREFIX: TextSetting = TextSetting {
    id: "worktree-branch-prefix",
    key: "branchNamePrefix",
    title: "Branch prefix",
    description: "New worktree branches start with this, as in t3/fix-login.",
    placeholder: "t3",
    width: 160.0,
};

/// Threads → days of inactivity before auto-settle.
pub static SETTLE_DAYS: TextSetting = TextSetting {
    id: "days-before-auto-settle",
    key: "sidebarAutoSettleAfterDays",
    title: "Days of inactivity before auto-settle",
    description: "Any new activity un-settles a thread automatically.",
    placeholder: "7",
    width: 96.0,
};

/// A field's text: what is being typed, else the saved value.
fn field_text(app: &App, field: &TextSetting) -> rune::TextEdit {
    app.settings_ui
        .fields
        .get(field.id)
        .cloned()
        .unwrap_or_else(|| {
            let saved = app.setting(field.key, Scope::Server, &Value::Null);
            rune::TextEdit::new(&match saved {
                Value::String(text) => text,
                Value::Null => String::new(),
                other => other.to_string(),
            })
        })
}

/// The row of a text setting: its field commits on Enter or blur.
pub fn text_field_row(app: &App, field: &'static TextSetting, palette: &Palette) -> El {
    let kit = palette.kit();
    let error = app.settings_ui.field_errors.get(field.id).cloned();
    let input = TextInput::new(&field_text(app, field))
        .placeholder(field.placeholder)
        .label(field.title)
        .width(Some(field.width))
        .height(crate::theme::metrics::CONTROL_HEIGHT_SM)
        .invalid(error.is_some())
        .on_edit(move |app: &mut App| app.settings_field(field.id, field.key))
        .on_submit(move |app: &mut App, _: &mut Tx| app.commit_settings_field(field.id, field.key))
        .build(&kit);
    let control = rune::el()
        .key(format!("settings/{}", field.id))
        .on_focus_within_change(move |app: &mut App, focused, _: &mut Tx| {
            if !focused {
                app.commit_settings_field(field.id, field.key);
            }
        })
        .child(input);
    let detail = error.as_deref().unwrap_or(field.description);
    highlighted(
        app,
        field.id,
        row_with(
            format!("settings/row/{}", field.id),
            field.title,
            detail,
            Some(control),
            palette,
        ),
        palette,
    )
}

fn auto_settle(app: &App, palette: &Palette) -> Vec<El> {
    let days = app.setting(SETTLE_DAYS.key, Scope::Server, &json!(7));
    let on = !days.is_null();
    let toggle = toggle_switch(
        "settings/auto-settle-inactive-threads",
        "Auto-settle inactive threads",
        on,
        palette,
    )
    .on_press(move |app: &mut App| {
        let next = if on { Value::Null } else { json!(7) };
        app.settings_ui.fields.remove(SETTLE_DAYS.id);
        app.set_setting(SETTLE_DAYS.key, Scope::Server, next, &json!(7));
    });
    let mut rows = vec![highlighted(
        app,
        "auto-settle-inactive-threads",
        row_with(
            "settings/row/auto-settle-inactive-threads".to_owned(),
            "Auto-settle inactive threads",
            "Sidebar threads with no activity for this long settle automatically.",
            Some(toggle),
            palette,
        ),
        palette,
    )];
    if on {
        rows.push(text_field_row(app, &SETTLE_DAYS, palette));
        rows.push(setting_row(app, &KEEP_WITH_PR, palette));
    }
    rows
}

/// `CompactIdleThreadsRow`: the mode, saved with the legacy switch older clients read.
fn compact_idle(app: &App, palette: &Palette) -> El {
    super::controls::setting_row(app, &COMPACT_IDLE, palette)
}

/// Settings → Browser.
pub fn browser(app: &App, palette: &Palette) -> El {
    let agents = if app.server_settings_ready() {
        group(rows(app, &BROWSER_AGENTS, palette), palette)
    } else {
        group(rows(app, &BROWSER_AGENTS[1..], palette), palette)
    };
    page(vec![
        super::controls::section("Agent access", None, agents, palette),
        grouped("Browsing", rows(app, &BROWSING, palette), palette),
        grouped("Recordings", rows(app, &RECORDINGS, palette), palette),
    ])
}

/// Settings → Devices.
pub fn devices(app: &App, palette: &Palette) -> El {
    let sources = row_with(
        "settings/row/device-sources".to_owned(),
        "This computer",
        "Simulators and emulators installed on the server's machine show in the Device panel.",
        Some(super::controls::status_pill(
            if app.setting_on("enableDeviceSupport", Scope::Server, false) {
                "On"
            } else {
                "Off"
            },
            if app.setting_on("enableDeviceSupport", Scope::Server, false) {
                palette.success
            } else {
                palette.muted
            },
            palette,
        )),
        palette,
    );
    page(vec![
        server_section("Devices", app, &DEVICES, palette),
        grouped("Device sources", vec![sources], palette),
    ])
}

/// Settings → Source control & issues.
pub fn source_control(app: &App, palette: &Palette) -> El {
    let checkout = app
        .vm
        .conversation
        .as_ref()
        .and_then(|conversation| conversation.cwd.clone());
    let git = row_with(
        "settings/row/source-control".to_owned(),
        "Source control",
        &checkout.map_or_else(
            || "Branches, pulls and fetches for the open thread's checkout.".to_owned(),
            |cwd| format!("Branches, pulls and fetches for {cwd}."),
        ),
        Some(
            super::controls::icon_action(
                "settings/open-git",
                "Open source control",
                &crate::icons::GIT_BRANCH,
                ButtonLook::Outline,
                palette,
            )
            .on_press(|app: &mut App| app.open_panel(Panel::Git)),
        ),
        palette,
    );
    let trackers = row_with(
        "settings/row/issue-trackers".to_owned(),
        "Issue trackers",
        "Agents read issues through the MCP servers you add, such as Linear or GitHub.",
        Some(
            super::controls::action(
                "settings/open-mcp",
                "MCP servers",
                ButtonLook::Outline,
                palette,
            )
            .on_press(|app: &mut App| app.open_panel(Panel::Mcp)),
        ),
        palette,
    );
    page(vec![
        grouped("Source control", vec![git], palette),
        server_section("Pull requests", app, &SOURCE_CONTROL, palette),
        grouped("Issue trackers", vec![trackers], palette),
    ])
}

/// Settings → Worktrees.
pub fn worktrees(app: &App, palette: &Palette) -> El {
    if !app.server_settings_ready() {
        return page(vec![super::controls::section(
            "Worktrees",
            None,
            server_pending(app, palette),
            palette,
        )]);
    }
    page(vec![
        grouped(
            "Worktrees",
            vec![
                worktrees_directory(app, palette),
                setting_row(app, &WORKTREES[0], palette),
                setting_row(app, &WORKTREES[1], palette),
            ],
            palette,
        ),
        grouped(
            "Branches",
            vec![
                setting_row(app, &WORKTREES[2], palette),
                text_field_row(app, &BRANCH_PREFIX, palette),
            ],
            palette,
        ),
    ])
}

/// `Worktree location`: the typed draft's directory, validated, saved on Enter or blur.
fn worktrees_directory(app: &App, palette: &Palette) -> El {
    let kit = palette.kit();
    let error = app.settings_errors.iter().find(|error| {
        error.field == t3_client_runtime::settings::SettingsField::WorktreesDirectory
    });
    let input = TextInput::new(&app.settings_directory)
        .placeholder("Default (inside the server's state folder)")
        .label("Worktree location")
        .width(Some(320.0))
        .height(crate::theme::metrics::CONTROL_HEIGHT_SM)
        .invalid(error.is_some())
        .on_edit(|app: &mut App| &mut app.settings_directory)
        .on_submit(|app: &mut App, _: &mut Tx| app.commit_worktrees_directory())
        .build(&kit);
    let control = rune::el()
        .key("settings/worktrees")
        .on_focus_within_change(|app: &mut App, focused, _: &mut Tx| {
            if !focused {
                app.commit_worktrees_directory();
            }
        })
        .child(input);
    let row = row_with(
        "settings/row/storage-worktrees-location".to_owned(),
        "Worktree location",
        "Folder where new worktrees are created, on any drive, such as ~/worktrees. Existing \
         worktrees stay where they are. Leave empty to use the T3 home folder.",
        Some(control),
        palette,
    );
    let row = match error {
        Some(error) => rune::col().w_full().child(row).child(
            rune::text(error.message.clone())
                .key("settings/worktrees-error")
                .role("alert")
                .font(palette.ui(super::controls::DESCRIPTION))
                .color(palette.error)
                .px(16.0)
                .pb(12.0),
        ),
        None => row,
    };
    highlighted(app, "storage-worktrees-location", row, palette)
}

/// Settings → Labs.
pub fn labs(app: &App, palette: &Palette) -> El {
    let mut beta = rows(app, &LABS_DEVICE, palette);
    if app.server_settings_ready() {
        beta.extend(rows(app, &LABS_SERVER, palette));
        page(vec![grouped("Beta", beta, palette)])
    } else {
        page(vec![
            grouped("Beta", beta, palette),
            super::controls::section("Server", None, server_pending(app, palette), palette),
        ])
    }
}
