//! The navigation's search (`searchSettings`): every query token must appear in a setting's
//! title, its page's name or its search terms; titles that match best come first.

use super::state::SettingsSection;
use super::state::SettingsSection::{
    About, Access, Appearance, Archive, Browser, Chat, Devices, Diffs, Environments, General,
    Keybindings, Labs, Maintenance, Projects, Providers, ScheduledTasks, Secrets, SnapShots,
    SourceControl, Threads, Tools, Voice, Worktrees,
};

/// A setting the search can find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchItem {
    /// Its id, which keys its row (`settings/row/<id>`).
    pub id: &'static str,
    /// Its title.
    pub title: &'static str,
    /// The page it is on.
    pub section: SettingsSection,
    /// More words it answers to.
    pub terms: &'static str,
}

const fn item(
    id: &'static str,
    title: &'static str,
    section: SettingsSection,
    terms: &'static str,
) -> SearchItem {
    SearchItem {
        id,
        title,
        section,
        terms,
    }
}

/// `normalizeSearchText`: lower case, whitespace runs folded to one space, trimmed. Accents stay
/// as typed (no NFKD here), which only matters for queries with combining marks.
#[must_use]
pub fn normalize(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn title_rank(title: &str, query: &str, tokens: &[&str]) -> u8 {
    if title == query {
        5
    } else if title.starts_with(query) {
        4
    } else if title.contains(query) {
        3
    } else if tokens.iter().all(|token| title.contains(token)) {
        2
    } else {
        0
    }
}

/// The settings `query` finds among those `shown` allows, best first; none for an empty query.
#[must_use]
pub fn search(query: &str, shown: impl Fn(&SearchItem) -> bool) -> Vec<&'static SearchItem> {
    let query = normalize(query);
    if query.is_empty() {
        return Vec::new();
    }
    let tokens: Vec<&str> = query.split(' ').collect();
    let mut found: Vec<(u8, usize, &'static SearchItem)> = ITEMS
        .iter()
        .enumerate()
        .filter(|(_, item)| shown(item))
        .filter_map(|(index, item)| {
            let title = normalize(item.title);
            let fields = [
                title.clone(),
                normalize(item.section.label()),
                normalize(item.terms),
            ];
            if !tokens
                .iter()
                .all(|token| fields.iter().any(|field| field.contains(token)))
            {
                return None;
            }
            let rank = title_rank(&title, &query, &tokens)
                .max(u8::from(fields.iter().any(|field| field.contains(&query))));
            Some((rank, index, item))
        })
        .collect();
    found.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
    found.into_iter().map(|(_, _, item)| item).collect()
}

/// Every setting the search finds (`SETTINGS_SEARCH_ITEMS`, for the pages this client draws),
/// in the web's order.
pub static ITEMS: [SearchItem; 160] = [
    item(
        "storage-worktree-keep-when",
        "Keep worktrees with local changes",
        Worktrees,
        "any local files uncommitted changes edited tracked files ignored env build output cleanup",
    ),
    item(
        "storage-delete-now",
        "Delete now",
        Maintenance,
        "storage cleanup run now results report removed kept failed",
    ),
    item(
        "storage-worktrees",
        "Worktree cleanup",
        Worktrees,
        "Delete worktrees with deleted threads disk storage automatic delete deleted archived threads old inactive merged settled unchanged worktrees retention days project inherit off custom",
    ),
    item(
        "storage-worktrees-location",
        "Worktree location",
        Worktrees,
        "worktree location folder directory path drive external disk",
    ),
    item(
        "storage-artifacts",
        "Artifacts and logs",
        Maintenance,
        "disk storage delete old browser artifacts screenshots captures rotated logs cleanup retention",
    ),
    item(
        "project-defaults",
        "Project defaults and overrides",
        Threads,
        "model workspace environments projects inheritance checkout",
    ),
    item(
        "project-overview",
        "Project overview",
        Projects,
        "Pin Pinned projects come first in project pickers. name icon emoji image checkout remove delete",
    ),
    item(
        "default-model",
        "Default model",
        Threads,
        "new thread project provider reasoning effort",
    ),
    item(
        "fallback-model",
        "Fallback model",
        Threads,
        "fallback agent provider out of usage new threads",
    ),
    item(
        "default-permissions",
        "Default runtime mode",
        Chat,
        "new thread default runtime mode supervised approvals auto accept edits full access default runtime mode approval supervised full access",
    ),
    item(
        "color-scheme",
        "Color scheme",
        Appearance,
        "appearance light dark system mode",
    ),
    item(
        "theme",
        "Themes",
        Appearance,
        "appearance colors palette custom import",
    ),
    item(
        "diff-color-scheme",
        "Diff colors",
        Diffs,
        "red green blue orange additions deletions changes counts palette colorblind",
    ),
    item(
        "chat-width",
        "Chat width",
        Appearance,
        "wide full width column layout messages composer monitor",
    ),
    item(
        "html-preview-width",
        "HTML preview width",
        Appearance,
        "wide full width inline page render chart dashboard artifact centered",
    ),
    item(
        "thread-details-items",
        "Thread details",
        Appearance,
        "customize show hide panel card environment editor scripts branch pull request git changes servers automations lineage usage limits 5 hour weekly quota tokens context window",
    ),
    item(
        "sidebar-row-layout",
        "Sidebar thread rows",
        Appearance,
        "customize layout sidebar thread row card line branch worktree environment machine project pull request issues terminals agents hide move",
    ),
    item(
        "effort-display",
        "Effort display",
        Appearance,
        "reasoning effort thinking bars graph word label level composer",
    ),
    item(
        "math-rendering",
        "Render math",
        Appearance,
        "latex tex katex equations formulas markdown",
    ),
    item("panel-animations", "Panel animations", Appearance, ""),
    item(
        "environment-identification",
        "Environment identification",
        Appearance,
        "rust edition ferris crab artwork badge pill label hide none",
    ),
    item(
        "interface-font",
        "Interface font",
        Appearance,
        "typography family size system sans fontFamilySans Inter SF Pro custom",
    ),
    item(
        "prompt-font",
        "Prompt font",
        Appearance,
        "typography family size composer input fontFamilyComposer mono custom",
    ),
    item(
        "code-font",
        "Code font",
        Appearance,
        "typography family size monospace code blocks diffs file previews fontFamilyCode SF Mono JetBrains Mono Menlo",
    ),
    item(
        "terminal-font",
        "Terminal font",
        Appearance,
        "typography family size monospace output fontFamilyTerminal SF Mono JetBrains Mono Menlo",
    ),
    item(
        "separate-fonts",
        "Separate fonts",
        Appearance,
        "typography advanced prompt code terminal font family size individually",
    ),
    item(
        "word-wrap",
        "Word wrap",
        Diffs,
        "long lines code blocks diffs file previews",
    ),
    item("composer-context", "Composer context", Appearance, ""),
    item(
        "project-grouping",
        "Project grouping",
        General,
        "combine matching repositories environments sidebar",
    ),
    item(
        "navigation-entries",
        "Navigation entries",
        General,
        "hide show sidebar tabs pull requests issues usage",
    ),
    item(
        "project-order",
        "Project order",
        General,
        "sort projects sidebar manual created recent",
    ),
    item(
        "snooze-options",
        "Snooze options",
        Threads,
        "snooze presets times later tonight tomorrow next week remind",
    ),
    item(
        "snooze-limited-threads",
        "Snooze until limits reset",
        Threads,
        "usage quota rate limit reset wake recover continue",
    ),
    item(
        "auto-resume-limited-threads",
        "Resume after usage limits",
        Threads,
        "usage quota rate limit reset recover continue",
    ),
    item(
        "working-shelf",
        "Working section",
        General,
        "hide fold running monitoring threads inbox sidebar shelf",
    ),
    item(
        "boring-sidebar",
        "Boring sidebar (group by project)",
        Labs,
        "beta folders project tree classic sidebar",
    ),
    item(
        "boring-sidebar-multiline",
        "Two-line folder rows",
        Labs,
        "beta boring sidebar folder rows multiline branch pull request details",
    ),
    item(
        "tool-call-visibility",
        "Tool calls in chat",
        Chat,
        "hide tool calls commands edits searches work log activity quiet chat zen final answers only",
    ),
    item(
        "screen-reader-announcements",
        "Screen reader announcements",
        Chat,
        "accessibility a11y screen reader nvda jaws voiceover orca narrator speech announce read aloud messages activity steps",
    ),
    item(
        "screen-reader-window-title",
        "Screen reader window title",
        Chat,
        "accessibility a11y screen reader nvda jaws voiceover orca narrator window title tab title alt tab taskbar thread status order working approval",
    ),
    item(
        "guest-links",
        "Guest links",
        Labs,
        "beta share guest invite link teammate watch t3 connect tunnel",
    ),
    item(
        "linked-environments-beta",
        "Linked environments",
        Labs,
        "beta link another machine vps peer agents work there delegate",
    ),
    item(
        "workflows-beta",
        "Workflows",
        Labs,
        "beta workflow durable runs automation steps schedule webhook folder",
    ),
    item(
        "workflow-skipped-runs",
        "Skipped runs kept",
        Labs,
        "workflow history retention delete old skipped runs webhook",
    ),
    item(
        "prompt-suggestions-beta",
        "Suggest next prompt",
        Labs,
        "beta tab autocomplete predict next message claude codex ghost text",
    ),
    item(
        "mcp-gateway-beta",
        "MCP gateway",
        Labs,
        "beta mcp server gateway sign in oauth token claude codex connector proxy",
    ),
    item(
        "simlock-hosts",
        "Simlock device hosts (alpha)",
        Labs,
        "beta alpha simlock callstack simulator emulator ios android pool lease gateway",
    ),
    item(
        "voice-transcription-destination",
        "Transcribe with",
        Voice,
        "send microphone audio dictation destination speech voice stt transcription environment machine consent privacy cloud OpenAI Grok OpenRouter",
    ),
    item(
        "voice-microphone",
        "Microphone",
        Voice,
        "mic input audio device order priority preferred",
    ),
    item(
        "dictation-shortcut-mode",
        "Dictation shortcut",
        Voice,
        "speech voice keyboard hotkey hold toggle auto",
    ),
    item(
        "speech-language",
        "Transcription language",
        Voice,
        "speech voice translate english auto detect",
    ),
    item(
        "speech-dictionary",
        "Dictionary",
        Voice,
        "Your dictionary speech voice transcription vocabulary names glossary alias",
    ),
    item(
        "speech-project-dictionary",
        "Project dictionary",
        Voice,
        "Shared dictionary speech voice transcription vocabulary shared dictionary team environment glossary",
    ),
    item(
        "speech-post-processing-model",
        "Cleanup model",
        Voice,
        "speech voice transcript cleanup provider model post-processing",
    ),
    item(
        "speech-correction-word",
        "Correction cue",
        Voice,
        "speech voice cleanup sorry scratch that fix mistake",
    ),
    item(
        "speech-silence-filtering",
        "Silence filtering",
        Voice,
        "voice speech vad silero pauses noise",
    ),
    item(
        "remove-filler-words",
        "Remove filler words",
        Voice,
        "voice speech transcription hesitation um uh cleanup",
    ),
    item(
        "speech-post-processing",
        "Clean up transcripts",
        Voice,
        "Cleanup speech transcription polish clean provider prompt post-processing",
    ),
    item(
        "speech-models",
        "Transcription models",
        Voice,
        "speech voice stt download whisper parakeet canary moonshine accuracy speed benchmark languages",
    ),
    item(
        "speech-hardware",
        "Transcription hardware and model unloading",
        Voice,
        "speech voice stt advanced gpu cpu acceleration memory unload idle",
    ),
    item(
        "speech-streaming",
        "Streaming transcription",
        Voice,
        "speech voice stt advanced native live preview batch after stopping slow lag",
    ),
    item(
        "microphone-test",
        "Test microphone",
        Voice,
        "test mic audio playback loopback record input level",
    ),
    item(
        "transcription-test",
        "Test model",
        Voice,
        "test voice speech model transcription recognition",
    ),
    item(
        "auto-settle-inactive-threads",
        "Auto-settle inactive threads",
        Threads,
        "sidebar inactivity days no activity automatically",
    ),
    item(
        "compact-idle-threads",
        "Compact idle threads",
        Providers,
        "claude context compaction idle cache tokens usage summary resume",
    ),
    item(
        "auto-settle-merged-threads",
        "Auto-settle merged threads",
        Diffs,
        "pull request merge closed automatically sidebar",
    ),
    item(
        "keep-threads-with-pull-requests",
        "Keep threads with a PR",
        Threads,
        "pull request inactivity auto-settle merge close sidebar",
    ),
    item(
        "days-before-auto-settle",
        "Days of inactivity before auto-settle",
        Threads,
        "thread timeout activity sidebar",
    ),
    item(
        "thread-notifications",
        "Thread notifications",
        General,
        "notification sound alert completion input approval desktop",
    ),
    item(
        "in-app-notifications",
        "In-app notifications",
        General,
        "notification toast popup completion input approval failure",
    ),
    item(
        "time-format",
        "Time format",
        General,
        "timestamp clock locale system browser os 12 hour 24 hour",
    ),
    item(
        "response-streaming",
        "Response streaming",
        Chat,
        "output token paragraph buffered wait turn legacy",
    ),
    item(
        "hide-whitespace-changes",
        "Hide whitespace changes",
        Diffs,
        "diff ignore spaces edits default",
    ),
    item(
        "default-diff-file-state",
        "Default diff file state",
        Diffs,
        "collapsed expanded collapse expand files pull request pr code tab",
    ),
    item(
        "diff-layout",
        "Diff layout",
        Diffs,
        "stacked split side by side unified inline view",
    ),
    item(
        "proactive-panels",
        "Open pull requests and changes panels proactively",
        Diffs,
        "proactive automatically open diff pull request pr right panel agent completion",
    ),
    item(
        "skills-in-slash-menu",
        "Show skills in slash menu",
        Chat,
        "command menu dollar $ slash /",
    ),
    item(
        "composer-rich-text",
        "Rich text composer",
        Chat,
        "composer rich text tiptap bold italic markdown styled wysiwyg",
    ),
    item(
        "send-shortcut",
        "Send shortcut",
        Chat,
        "enter return command ctrl multiline prompt new line composer",
    ),
    item(
        "follow-up-behavior",
        "Follow-up behavior",
        Chat,
        "queue steer running turn send default behavior composer",
    ),
    item(
        "side-thread-open-target",
        "Open subagents and side chats in",
        Chat,
        "subagent side chat linked thread click right panel side panel main view command ctrl middle click",
    ),
    item(
        "provider-update-checks",
        "Provider update checks",
        Maintenance,
        "installed cli versions newer available codex claude cursor grok fx kiro opencode",
    ),
    item(
        "continue-threads-after-server-update",
        "Continue threads after restarts",
        Maintenance,
        "resume running active interrupted work restart reboot machine crash desktop update automatically",
    ),
    item(
        "keep-awake-while-agents-work",
        "Keep awake while agents work",
        Chat,
        "caffeinate sleep prevent stay awake power laptop lid inhibit",
    ),
    item(
        "background-activity",
        "Background activity",
        Maintenance,
        "balanced performance battery saver advanced git fetch provider health refresh host power monitor idle policy",
    ),
    item(
        "new-threads",
        "New threads",
        Threads,
        "default workspace mode draft local worktree",
    ),
    item(
        "worktree-submodules",
        "Submodules",
        Worktrees,
        "git submodule init recursive top-level none worktree t3.json",
    ),
    item(
        "start-from-origin",
        "Start from remote",
        Worktrees,
        "new worktrees start remote origin latest fetched branch local",
    ),
    item(
        "add-project-starts-in",
        "Add project starts in",
        Threads,
        "base directory folder browser path home",
    ),
    item(
        "ghq-clone-layout",
        "Clone into host folders",
        Threads,
        "ghq clone destination host owner repository root layout",
    ),
    item(
        "preferred-editor",
        "Preferred editor",
        General,
        "open in editor ide default vscode cursor zed finder files",
    ),
    item(
        "unpin-confirmation",
        "Unpin confirmation",
        General,
        "ask before thread pinned section",
    ),
    item(
        "archive-confirmation",
        "Archive confirmation",
        General,
        "ask before thread second click inline action",
    ),
    item(
        "delete-confirmation",
        "Delete confirmation",
        General,
        "ask before thread chat history",
    ),
    item(
        "terminal-close-confirmation",
        "Terminal close confirmation",
        General,
        "",
    ),
    item(
        "text-generation-model",
        "Text generation model",
        Threads,
        "generated thread titles source control content default provider",
    ),
    item(
        "thread-title-instructions",
        "Thread title instructions",
        Threads,
        "generated thread titles prompt custom style naming rename regenerate",
    ),
    item(
        "app-version",
        "Version",
        About,
        "about check for updates download install upgrade release",
    ),
    item(
        "cli-command",
        "t3 command",
        About,
        "cli terminal shell path install command line",
    ),
    item(
        "mobile-app",
        "Mobile app",
        About,
        "phone tablet iPhone iPad iOS Android App Store Google Play QR",
    ),
    item(
        "privacy-policy",
        "Privacy policy",
        About,
        "telemetry analytics usage data tracking legal opt out",
    ),
    item(
        "diagnostics",
        "Diagnostics",
        Maintenance,
        "logs traces processes resource history failures spans cpu memory Live Processes Latest Failures Most Common Failures Slowest Spans Top Span Names",
    ),
    item(
        "open-source-licenses",
        "Open source licenses",
        About,
        "Third-party notices",
    ),
    item(
        "keybindings",
        "Keybindings",
        Keybindings,
        "keyboard shortcuts hotkeys commands bindings json",
    ),
    item(
        "snap-shot-enabled",
        "SnapShots",
        SnapShots,
        "window capture screenshot",
    ),
    item(
        "snap-shot-accessibility",
        "Include app text",
        SnapShots,
        "capture accessibility data text UI structure elements privacy omit agent context",
    ),
    item("snap-shot-shortcut", "Capture shortcut", SnapShots, ""),
    item("snap-shot-sound", "Capture sound", SnapShots, ""),
    item("snap-shot-flash", "Capture flash", SnapShots, ""),
    item("snap-shot-animations", "Capture animations", SnapShots, ""),
    item(
        "providers",
        "Providers",
        Providers,
        "ChatGPT account agents cli codex claude cursor grok fx kiro opencode antigravity google sign in sign out install subscription instances authentication api key models configuration binary path config directory codex_home shadow home endpoint arguments environment variables display name accent color custom favorite hidden auto compact native sessions import resume",
    ),
    item(
        "usage-providers",
        "Usage providers",
        Providers,
        "usage sources CLIProxyAPI CLI proxy hub quota subscription limits management key add remove",
    ),
    item(
        "provider-health-check-interval",
        "Health check interval",
        Providers,
        "refresh availability versions auth state models background probes seconds off",
    ),
    item("scheduled-tasks", "Scheduled tasks", ScheduledTasks, ""),
    item(
        "mcp-servers",
        "MCP servers",
        Tools,
        "tools mcp server add edit remove sign in sign out oauth gateway connector token revoke import mcp servers claude codex grok cursor kiro antigravity config",
    ),
    item(
        "agent-browser-access",
        "Agent browser access",
        Browser,
        "allow disable enable open drive preview tools sessions project override",
    ),
    item(
        "device-sources",
        "Device sources",
        Devices,
        "device hosts ssh remote mac mini identity key connection eas expo cloud simlock pool gateway local simulators",
    ),
    item(
        "agent-device-access",
        "Agents can use devices",
        Devices,
        "allow simulator emulator ios android drive tools sessions",
    ),
    item(
        "device-hub",
        "Use devices",
        Devices,
        "device hub simulator emulator ios android install start version",
    ),
    item(
        "device-platform-support",
        "Local simulators",
        Devices,
        "simulator support xcode android studio sdk avd runtime",
    ),
    item("browser-profiles", "Browser profiles", Browser, ""),
    item(
        "browser-default-profile",
        "Default browser profile",
        Browser,
        "",
    ),
    item(
        "browser-default-viewport",
        "Default browser viewport",
        Browser,
        "preview size width height device desktop mobile rotate",
    ),
    item(
        "browser-default-zoom",
        "Default browser zoom",
        Browser,
        "preview page scale tabs percent",
    ),
    item(
        "browser-default-appearance",
        "Default browser appearance",
        Browser,
        "preview color scheme light dark system os",
    ),
    item(
        "browser-recording-frame-rate",
        "Browser recording frame rate",
        Browser,
        "",
    ),
    item(
        "browser-recording-key-presses",
        "Show key presses in recordings",
        Browser,
        "browser preview keyboard shortcuts keystrokes overlay capture",
    ),
    item(
        "browser-recording-mouse-presses",
        "Show mouse presses in recordings",
        Browser,
        "browser preview clicks buttons drag overlay capture",
    ),
    item(
        "browser-link-target",
        "Open links in",
        Browser,
        "links default browser in-app browser external open",
    ),
    item(
        "browser-search-engine",
        "Search engine",
        Browser,
        "address bar duckduckgo google bing brave kagi ecosia custom url",
    ),
    item(
        "pull-request-links-open-in-app",
        "Open pull requests in R3",
        Diffs,
        "",
    ),
    item(
        "browser-auto-show-floating-preview",
        "Auto-show floating preview",
        Browser,
        "agent opens browser device simulator pop into view hide",
    ),
    item(
        "automatic-pull",
        "Automatically pull",
        SourceControl,
        "auto pull default branch current checkout fast forward upstream",
    ),
    item(
        "remove-agent-credits-on-merge",
        "Remove agent credits when merging",
        SourceControl,
        "",
    ),
    item(
        "pull-request-merge-method",
        "Default merge method",
        SourceControl,
        "pull request merge squash rebase last selected",
    ),
    item(
        "issue-trackers",
        "Issue trackers",
        SourceControl,
        "linear jira issues tracker team api key connect bind project",
    ),
    item(
        "source-control",
        "Source control",
        SourceControl,
        "Version Control Server environment",
    ),
    item(
        "git-fetch-interval",
        "Git fetch interval",
        Maintenance,
        "automatic remote branch refresh background credentials security keys seconds off",
    ),
    item(
        "worktree-branch-naming",
        "Worktree branch naming",
        Worktrees,
        "static semantic prefix custom prompt instructions feat fix refactor chore",
    ),
    item(
        "source-control-writing-style",
        "Commit and pull request writing",
        SourceControl,
        "repository conventions conventional commits custom instructions commit messages change pr pull request merge request titles descriptions body style prompt write my own",
    ),
    item(
        "follow-change-request-templates",
        "Follow pull request templates",
        SourceControl,
        "repository pr pull request merge request change request description structure",
    ),
    item(
        "source-control-writer-model",
        "Source control writer model",
        SourceControl,
        "override generated commit change request pr titles descriptions branch bookmark",
    ),
    item(
        "review-guides",
        "Review guides (beta)",
        SourceControl,
        "pull request pr guided review guide tour beta experimental",
    ),
    item(
        "review-guide-model",
        "Review guide model",
        SourceControl,
        "pull request pr guided review guide brief maintainer",
    ),
    item(
        "review-guide-instructions",
        "Review guide instructions",
        SourceControl,
        "pull request pr guided review guide preferences taste prompt custom",
    ),
    item(
        "project-actions",
        "Actions",
        Projects,
        "commands scripts setup run dev server checkout worktree t3.json import",
    ),
    item(
        "project-repositories",
        "Repositories",
        Projects,
        "tracked folders multi repo workspace code-workspace rescan add folder",
    ),
    item(
        "environment-icon",
        "Environment icon",
        Access,
        "machine glyph sidebar mac mini studio laptop desktop server cloud vm",
    ),
    item(
        "local-environment",
        "Local environment",
        Environments,
        "turn off on disable enable local server agents remote only restart",
    ),
    item(
        "network-access",
        "Network access",
        Access,
        "expose backend remote pairing local machine interfaces host restart",
    ),
    item(
        "tailscale-https",
        "Tailscale HTTPS",
        Access,
        "serve magicdns endpoint remote secure network",
    ),
    item(
        "mcp-url",
        "MCP URL",
        Access,
        "outside agents chatgpt claude codex hosted bot oauth server address copy",
    ),
    item(
        "preview-tunnel",
        "Preview tunnel",
        Access,
        "localhost loopback port forwarding open on this device browser tabs stream security",
    ),
    item(
        "connections-environment",
        "This machine",
        Access,
        "connections server backend local remote access administrative permissions scope pairing links qr code authorized clients sessions revoke endpoint",
    ),
    item(
        "remote-environments",
        "Environments",
        Environments,
        "add pair backend host code ssh config agent tunnel saved t3 connect",
    ),
    item(
        "load-balancing",
        "Load balancing",
        Environments,
        "automatic machine environment resources cpu memory capacity preference weight shared projects",
    ),
    item(
        "pull-request-routing",
        "Pull request sharing",
        Environments,
        "",
    ),
    item(
        "secret-providers",
        "Secret providers",
        Secrets,
        "1password vault credentials api key",
    ),
    item(
        "secret-providers-add",
        "Add secret provider",
        Secrets,
        "new 1password vault op cli account",
    ),
    item(
        "archive",
        "Archived threads",
        Archive,
        "restore reopen deleted history projects",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_that_match_best_come_first_and_pages_match_their_settings() {
        let found = search("notif", |_| true);
        assert_eq!(
            found.first().map(|item| item.id),
            Some("thread-notifications")
        );
        assert!(found.iter().any(|item| item.id == "in-app-notifications"));
        let snapshots = search("snapshots", |_| true);
        let on_page = ITEMS
            .iter()
            .filter(|item| item.section == SnapShots)
            .count();
        assert!(on_page > 0);
        assert_eq!(
            snapshots
                .iter()
                .filter(|item| item.section == SnapShots)
                .count(),
            on_page,
            "a page's name finds every setting on it"
        );
        assert!(search("  ", |_| true).is_empty());
        assert!(search("zzzz-nothing", |_| true).is_empty());
    }

    #[test]
    fn every_item_is_on_a_page_the_navigation_lists() {
        assert!(!ITEMS.is_empty());
        for item in &ITEMS {
            assert!(
                SettingsSection::ALL.contains(&item.section),
                "case {}",
                item.id
            );
        }
    }
}
