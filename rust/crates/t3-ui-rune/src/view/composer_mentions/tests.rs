use serde_json::json;
use t3_client_runtime::client::{ProjectEntries, ProjectEntry, ProjectEntryKind};

use super::*;
use crate::view::model_picker::{MatchTiers, score_query_match};

fn trigger(kind: TriggerKind, query: &str, start: usize, end: usize) -> Trigger {
    Trigger {
        kind,
        query: query.to_owned(),
        start,
        end,
    }
}

#[test]
fn triggers_are_the_token_at_the_caret() {
    use TriggerKind::{Command, Path, Skill};
    assert_eq!(detect("@", 1), Some(trigger(Path, "", 0, 1)));
    assert_eq!(
        detect("look at @src/ma", 15),
        Some(trigger(Path, "src/ma", 8, 15))
    );
    assert_eq!(
        detect("@src/main.rs please", 7),
        Some(trigger(Path, "src/ma", 0, 7)),
        "only what precedes the caret"
    );
    assert_eq!(detect("first\n@app", 10), Some(trigger(Path, "app", 6, 10)));
    assert_eq!(detect("/mo", 3), Some(trigger(Command, "mo", 0, 3)));
    assert_eq!(detect("then /", 6), Some(trigger(Command, "", 5, 6)));
    assert_eq!(detect("$rev", 4), Some(trigger(Skill, "rev", 0, 4)));
    assert_eq!(
        detect("€rev", 6),
        Some(trigger(Skill, "rev", 0, 6)),
        "any currency sign"
    );
    assert_eq!(
        detect("café @x", 8),
        Some(trigger(Path, "x", 6, 8)),
        "byte offsets"
    );
    assert_eq!(
        detect("café @x", 4),
        None,
        "a caret inside a character backs off it"
    );
    assert_eq!(
        detect("@x", 99),
        Some(trigger(Path, "x", 0, 2)),
        "a caret past the end clamps"
    );
    for (text, caret) in [
        ("", 0),
        ("plain words", 11),
        ("mail me@host", 12),
        ("/usr/bin", 4),
        ("ls /usr/", 8),
        ("costs $5", 8),
        ("€9.99", 7),
        ("$10k.", 5),
        ("($5)", 4),
        ("@src ", 5),
    ] {
        assert_eq!(detect(text, caret), None, "{text:?} at {caret}");
    }
}

#[test]
fn currency_amounts_are_not_skills() {
    for amount in ["5", "9.99", "10k", "1,000", ".5", "3e9", "10k.", "5)"] {
        assert!(is_currency_amount(amount), "{amount}");
    }
    for skill in ["", "rev", "5x", "1e", "k5", "deploy-2"] {
        assert!(!is_currency_amount(skill), "{skill}");
    }
}

#[test]
fn matches_score_like_search_ranking() {
    let tiers = MatchTiers {
        exact: 0,
        prefix: Some(2),
        boundary: Some(4),
        includes: Some(6),
        fuzzy: Some(100),
        markers: &['-', '_', '/'],
        ignore_position: false,
    };
    let score = |value: &str, query: &str| score_query_match(value, query, &tiers);
    assert_eq!(score("model", "model"), Some(0));
    assert_eq!(
        score("model", "mo"),
        Some(2 + 3),
        "prefix plus the length left"
    );
    assert_eq!(
        score("reload-skills", "skills"),
        Some(4 + 7 * 2 + 7),
        "a word start"
    );
    assert_eq!(score("keybindings", "bind"), Some(6 + 3 * 2 + 7), "inside");
    assert_eq!(
        score("terminal", "tml"),
        Some(100 + 5 + 5 * 3 + 5),
        "in order"
    );
    assert_eq!(score("terminal", "xyz"), None);
    assert_eq!(score("", "a"), None);
}

#[test]
fn commands_run_the_window_and_pass_the_rest_to_the_agent() {
    let names =
        |items: &[MentionItem]| -> Vec<String> { items.iter().map(MentionItem::label).collect() };
    let provider = [
        json!({ "name": "compact", "description": "Compact the conversation" }),
        json!({ "name": "review", "input": { "hint": "Review a pull request" } }),
        json!({ "name": "model", "description": "The provider's own model switch" }),
        json!({ "name": "  " }),
    ];
    let all = commands(&provider, "", true);
    assert_eq!(
        names(&all),
        [
            "/new",
            "/model",
            "/settings",
            "/git",
            "/terminal",
            "/mcp",
            "/keybindings",
            "/environments",
            "/clear",
            "/plan",
            "/compact",
            "/review",
        ]
    );
    let described = |name: &str| {
        all.iter()
            .find(|item| item.label() == name)
            .map(|item| item.description().to_owned())
    };
    assert_eq!(
        described("/compact").as_deref(),
        Some("Compact the conversation")
    );
    assert_eq!(
        described("/review").as_deref(),
        Some("Review a pull request")
    );
    assert_eq!(
        described("/model").as_deref(),
        Some("Switch response model for this thread"),
        "the window's own command wins"
    );
    assert_eq!(
        names(&commands(&provider, "", false)).len(),
        UI_COMMANDS.len(),
        "away from the start only the window's own commands run"
    );
    assert_eq!(names(&commands(&provider, "mo", true))[0], "/model");
    assert_eq!(names(&commands(&provider, "/comp", true)), ["/compact"]);
    assert_eq!(names(&commands(&provider, "term", true))[0], "/terminal");
    assert_eq!(
        names(&commands(&provider, "shortcuts", true)),
        ["/keybindings"],
        "descriptions match too"
    );
    assert!(commands(&provider, "zzzz", true).is_empty());
}

#[test]
fn skills_list_what_a_user_can_invoke_best_match_first() {
    let provider = [
        json!({ "name": "deploy", "path": "/r/.claude/skills/deploy", "enabled": true,
                "scope": "repo", "shortDescription": "Ship to production" }),
        json!({ "name": "review-pr", "path": "/h/.claude/skills/review", "enabled": true,
                "scope": "user", "displayName": "Review PR", "description": "Review a pull request" }),
        json!({ "name": "Deploy", "path": "/x", "enabled": true }),
        json!({ "name": "secret", "path": "/x", "enabled": false }),
        json!({ "name": "agent-only", "path": "/x", "enabled": true, "userInvocable": false }),
        json!({ "name": "lint", "path": "/h/.codex/plugins/lint/SKILL.md", "enabled": true }),
    ];
    let all = skills(&provider, "");
    assert_eq!(
        all.iter().map(MentionItem::label).collect::<Vec<_>>(),
        ["deploy", "Review PR", "lint"],
        "enabled, user-invocable, once per name, in their order"
    );
    let MentionItem::Skill {
        description,
        source,
        ..
    } = &all[1]
    else {
        panic!("a skill");
    };
    assert_eq!(
        (description.as_str(), *source),
        ("Review a pull request", "Personal")
    );
    assert!(
        matches!(&all[2], MentionItem::Skill { source: "App", description, .. } if description == "Run provider skill")
    );
    let found = skills(&provider, "$rev");
    assert_eq!(
        found.first().map(MentionItem::label).as_deref(),
        Some("Review PR")
    );
    let found = skills(&provider, "production");
    assert_eq!(found.len(), 1, "short descriptions match: {found:?}");
    assert!(skills(&provider, "nothing-like-it").is_empty());
}

#[test]
fn rows_show_a_name_and_its_folder() {
    let file = MentionItem::Path {
        path: "src/view/composer.rs".into(),
        kind: ProjectEntryKind::File,
    };
    assert_eq!(
        (file.label(), file.description()),
        ("composer.rs".to_owned(), "src/view")
    );
    let top = MentionItem::Path {
        path: "Cargo.toml".into(),
        kind: ProjectEntryKind::File,
    };
    assert_eq!(
        (top.label(), top.description()),
        ("Cargo.toml".to_owned(), "")
    );
    assert_eq!(path_mention("src/a.rs"), "@src/a.rs ");
    assert_eq!(path_mention("docs/Read me.md"), "@\"docs/Read me.md\" ");
}

#[test]
fn a_search_ticket_only_lands_answers_newer_than_the_last() {
    let search = EntrySearch::default();
    let target = |query: &str| SearchTarget {
        cwd: "/w".into(),
        query: query.into(),
    };
    let first = search.ask(target("a"), None).expect("a new search");
    assert!(
        search.ask(target("a"), None).is_none(),
        "the same search is asked once"
    );
    let second = search.ask(target("ab"), None).expect("a newer search");
    assert!(!first.is_current() && second.is_current());
    let found = |path: &str| {
        Ok(ProjectEntries {
            entries: vec![ProjectEntry {
                path: path.into(),
                kind: ProjectEntryKind::File,
                ignored: false,
            }],
            truncated: false,
        })
    };
    second.answer(target("ab"), found("ab.rs"));
    first.answer(target("a"), found("a.rs"));
    assert!(search.take_fresh());
    assert!(!search.take_fresh(), "taken once");
    {
        let slot = search.slot();
        let answer = slot.answer.as_ref().expect("an answer");
        assert_eq!(
            answer.target,
            target("ab"),
            "a late older answer is dropped"
        );
    }
    assert_ne!(first, second);
    assert_eq!(second.clone(), second);
}

/// The composer in a live window: thread `t1` of `postplan` (`/w/postplan`), on Claude.
mod window {
    use rune::{Key, KeyEvent, Mods, Runtime};
    use serde_json::json;
    use t3_client_runtime::client::{ProjectEntries, ProjectEntry, ProjectEntryKind};
    use tokio::sync::mpsc;

    use super::super::SearchTarget;
    use crate::app::{App, Overlay, Panel, UiCommand};
    use crate::view::model_picker::tests::window::{open, settle, store};

    fn composer() -> (Runtime<App>, mpsc::UnboundedReceiver<UiCommand>) {
        let store = store();
        let mut providers = store.read(|state| state.config().expect("config").providers.clone());
        providers[0]["skills"] = json!([
            { "name": "deploy", "path": "/w/.claude/skills/deploy", "enabled": true,
              "scope": "repo", "shortDescription": "Ship to production" }
        ]);
        providers[0]["slashCommands"] =
            json!([{ "name": "review", "description": "Review changes" }]);
        store.update(|state| state.set_providers(providers));
        let (mut runtime, mut commands) = open(store, (1440.0, 900.0), true);
        focus(&mut runtime);
        while commands.try_recv().is_ok() {}
        (runtime, commands)
    }

    fn focus(runtime: &mut Runtime<App>) {
        runtime.click("composer/editor");
        settle(runtime);
        assert!(runtime.state.draft.focused, "the click focuses the draft");
    }

    fn press(runtime: &mut Runtime<App>, key: Key, mods: Mods) {
        runtime.key(KeyEvent { key, mods });
        runtime.frame(0.016);
    }

    fn type_text(runtime: &mut Runtime<App>, text: &str) {
        for glyph in text.chars() {
            press(runtime, Key::Text(glyph.to_string()), Mods::default());
        }
    }

    fn rect(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
        runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0
    }

    fn searches(commands: &mut mpsc::UnboundedReceiver<UiCommand>) -> Vec<UiCommand> {
        std::iter::from_fn(|| commands.try_recv().ok())
            .filter(|command| matches!(command, UiCommand::SearchProjectEntries { .. }))
            .collect()
    }

    fn entry(path: &str, kind: ProjectEntryKind) -> ProjectEntry {
        ProjectEntry {
            path: path.into(),
            kind,
            ignored: false,
        }
    }

    #[test]
    fn at_searches_the_workspace_and_picks_a_file_with_the_keyboard() {
        let (mut runtime, mut commands) = composer();
        type_text(&mut runtime, "Fix @comp");
        let sent = searches(&mut commands);
        let Some(UiCommand::SearchProjectEntries { cwd, query, ticket }) = sent.last().cloned()
        else {
            panic!("a workspace search: {sent:?}");
        };
        assert_eq!((cwd.as_str(), query.as_str()), ("/w/postplan", "comp"));
        assert_eq!(sent.len(), "@comp".len(), "one search per distinct query");
        // While the answer is out, the drawer says so above the card.
        settle(&mut runtime);
        let drawer = rect(&runtime, "composer/mentions");
        let card = rect(&runtime, "composer");
        assert!(runtime.presented("composer/mentions/empty").is_some());
        assert!(
            (drawer[1] + drawer[3] - (card[1] + 17.0)).abs() < 1.0,
            "tucked 17pt under the card's top: {drawer:?} {card:?}"
        );
        assert!(
            (drawer[0] - (card[0] + 22.0)).abs() < 1.0
                && (drawer[2] - (card[2] - 44.0)).abs() < 1.0,
            "inset 22pt each side: {drawer:?} {card:?}"
        );
        ticket.answer(
            SearchTarget { cwd, query },
            Ok(ProjectEntries {
                entries: vec![
                    entry("src/components", ProjectEntryKind::Directory),
                    entry("src/components/Composer.tsx", ProjectEntryKind::File),
                ],
                truncated: false,
            }),
        );
        runtime.update(|app, tx| {
            assert!(crate::app::poll(app, 0.0, tx), "an answer redraws");
        });
        settle(&mut runtime);
        let first = "composer/mention/path:Directory:src/components";
        let second = "composer/mention/path:File:src/components/Composer.tsx";
        assert!(runtime.presented(first).is_some() && runtime.presented(second).is_some());
        let active = |runtime: &Runtime<App>| {
            let trigger = runtime.state.mention_trigger().expect("open");
            let menu = runtime.state.mention_menu(&trigger);
            menu.active.map(|at| menu.items[at].id())
        };
        assert_eq!(
            active(&runtime).as_deref(),
            Some("path:Directory:src/components")
        );
        press(&mut runtime, Key::Down, Mods::default());
        assert_eq!(
            active(&runtime).as_deref(),
            Some("path:File:src/components/Composer.tsx")
        );
        press(&mut runtime, Key::Down, Mods::default());
        assert_eq!(
            active(&runtime).as_deref(),
            Some("path:Directory:src/components"),
            "wraps"
        );
        press(&mut runtime, Key::Up, Mods::default());
        assert!(runtime.state.draft.focused, "the caret keeps its focus");
        press(&mut runtime, Key::Enter, Mods::default());
        assert_eq!(
            runtime.state.draft.text,
            "Fix @src/components/Composer.tsx "
        );
        assert!(runtime.state.mention_trigger().is_none());
        settle(&mut runtime);
        assert!(
            runtime.presented("composer/mentions").is_none(),
            "the drawer closes"
        );
        assert!(
            !std::iter::from_fn(|| commands.try_recv().ok())
                .any(|command| matches!(command, UiCommand::Send { .. })),
            "Enter picked instead of sending"
        );
    }

    #[test]
    fn escape_closes_the_drawer_until_another_trigger() {
        let (mut runtime, _commands) = composer();
        type_text(&mut runtime, "/");
        settle(&mut runtime);
        assert!(runtime.presented("composer/mention/slash:new").is_some());
        assert!(
            runtime.presented("composer/mention/slash:review").is_some(),
            "the provider's"
        );
        press(&mut runtime, Key::Escape, Mods::default());
        settle(&mut runtime);
        assert!(runtime.presented("composer/mentions").is_none());
        type_text(&mut runtime, "mo");
        settle(&mut runtime);
        assert!(
            runtime.presented("composer/mentions").is_none(),
            "the same trigger stays closed"
        );
        type_text(&mut runtime, " $");
        settle(&mut runtime);
        assert!(
            runtime.presented("composer/mention/skill:deploy").is_some(),
            "a new one opens"
        );
        press(&mut runtime, Key::Tab, Mods::default());
        assert_eq!(runtime.state.draft.text, "/mo $deploy ");
    }

    #[test]
    fn slash_commands_run_window_actions_or_go_to_the_agent() {
        let (mut runtime, _commands) = composer();
        type_text(&mut runtime, "/mod");
        settle(&mut runtime);
        press(&mut runtime, Key::Enter, Mods::default());
        assert_eq!(
            runtime.state.overlay,
            Overlay::ModelPicker,
            "/model opens the picker"
        );
        assert_eq!(runtime.state.draft.text, "", "the command leaves the draft");
        settle(&mut runtime);
        assert!(runtime.presented("model-picker").is_some());
        runtime.state.close_overlay();
        settle(&mut runtime);
        focus(&mut runtime);
        type_text(&mut runtime, "/git");
        press(&mut runtime, Key::Enter, Mods::default());
        assert_eq!(runtime.state.panel, Some(Panel::Git));
        runtime.state.close_panel();
        settle(&mut runtime);
        focus(&mut runtime);
        type_text(&mut runtime, "/comp");
        press(&mut runtime, Key::Enter, Mods::default());
        assert_eq!(runtime.state.draft.text, "/compact ", "left for the agent");
    }

    #[test]
    fn shift_enter_breaks_the_line_and_enter_sends() {
        let (mut runtime, mut commands) = composer();
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        type_text(&mut runtime, "/");
        assert!(runtime.state.mention_trigger().is_some());
        press(&mut runtime, Key::Enter, shift);
        assert_eq!(
            runtime.state.draft.text, "/\n",
            "Shift+Enter is a newline, menu or not"
        );
        assert!(runtime.state.mention_trigger().is_none());
        type_text(&mut runtime, "ship it");
        press(&mut runtime, Key::Enter, Mods::default());
        let sent: Vec<_> = std::iter::from_fn(|| commands.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::Send { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            sent,
            ["/\nship it"],
            "plain Enter sends once the drawer is closed"
        );
    }

    #[test]
    fn the_composer_grows_smoothly_as_typing_wraps() {
        let (mut runtime, _commands) = composer();
        press(
            &mut runtime,
            Key::Text("words that wrap ".repeat(9)),
            Mods::default(),
        );
        settle(&mut runtime);
        let before = rect(&runtime, "composer")[3];
        // Typing lands at once; the card around it eases to the new height.
        press(
            &mut runtime,
            Key::Text("words that wrap ".repeat(9)),
            Mods::default(),
        );
        let during = rect(&runtime, "composer")[3];
        settle(&mut runtime);
        let after = rect(&runtime, "composer")[3];
        assert!(
            after > before + 10.0,
            "wrapped lines grow the card: {before} -> {after}"
        );
        assert!(
            during > before && during < after,
            "it eases between heights: {before} -> {during} -> {after}"
        );
    }

    #[test]
    fn a_row_picks_on_press_over_the_timeline() {
        let (mut runtime, _commands) = composer();
        type_text(&mut runtime, "/");
        settle(&mut runtime);
        let row = rect(&runtime, "composer/mention/slash:terminal");
        let card = rect(&runtime, "composer");
        assert!(
            row[1] + row[3] <= card[1],
            "rows sit above the card: {row:?} {card:?}"
        );
        runtime.click("composer/mention/slash:terminal");
        settle(&mut runtime);
        assert_eq!(runtime.state.draft.text, "", "the command leaves the draft");
        assert!(runtime.state.ui.terminal_open, "/terminal opens the drawer");
    }

    #[test]
    fn the_drawer_and_popovers_ease_in() {
        let (mut runtime, _commands) = composer();
        type_text(&mut runtime, "/");
        let entering = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer/mentions"))
            .expect("the drawer mounts on the keystroke");
        assert!(
            entering.opacity < 1.0 && entering.scale < 1.0,
            "fades and grows in: {} {}",
            entering.opacity,
            entering.scale
        );
        settle(&mut runtime);
        let settled = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer/mentions"))
            .expect("open");
        assert!((settled.opacity - 1.0).abs() < 1e-3 && (settled.scale - 1.0).abs() < 1e-3);
        press(&mut runtime, Key::Escape, Mods::default());
        runtime.click("composer/model");
        runtime.frame(0.016);
        let picker = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("model-picker"))
            .expect("the picker mounts on the click");
        assert!(
            picker.opacity < 1.0,
            "the picker eases in: {}",
            picker.opacity
        );
        settle(&mut runtime);
        assert!(runtime.presented("model-picker").is_some());
    }
}
