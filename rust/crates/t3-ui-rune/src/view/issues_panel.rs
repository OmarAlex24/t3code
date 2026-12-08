//! The Issues view (`_chat.issues.tsx`): every project's issues from `issues.list`, filtered by
//! state and searched in place, in one section per tracker account, each row opening on its
//! tracker and starting (or reopening) the thread that works on it.

use rune::{Cursor, El, Icon, TextEdit, col, row, text};
use t3_client_runtime::utility_rpc::{
    Feed, Fetched, IssueCategory, IssueEntry, IssueGroup, IssueList, IssueStateFilter,
    UtilityRequest, Wake,
};

use super::pull_requests_panel::{
    Context, age, author, avatar, draft_ink, ghost_rows, labels, merged_ink, open_ink, page,
    quick_action, refresh_button, row_body, row_frame, row_lines, segment, segment_track, signal,
};
use crate::app::{App, UiCommand};
use crate::icons;
use crate::theme::{Palette, type_};
use crate::view::ButtonLook;
use crate::view::parts::{self, Bind, Tone, banner, empty_state};

/// What the Issues view asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueAction {
    /// List another state.
    Filter(IssueStateFilter),
    /// Read the list again.
    Refresh,
    /// Empty the search.
    ClearSearch,
    /// Open the thread linked to an issue.
    OpenThread(String),
    /// Start a thread in a project with a draft about an issue.
    StartThread {
        /// The project the issue was read for.
        project_id: String,
        /// The composer's draft.
        prompt: String,
    },
}

/// The view's model: the filter and search, and the last listing.
#[derive(Default)]
pub struct IssuesPanel {
    /// The state listed.
    pub state: IssueStateFilter,
    /// The search over the loaded rows.
    pub search: TextEdit,
    /// The last listing that arrived.
    pub list: Option<IssueList>,
    /// Why the last read failed.
    pub error: Option<String>,
    /// Whether the server has no `issues.list`.
    pub unsupported: bool,
    /// Where reads land.
    pub feed: Feed<IssueList>,
}

impl IssuesPanel {
    /// Asks for the listing; the request goes to the runtime thread.
    pub fn request(&mut self, wake: Option<Wake>) -> UtilityRequest {
        UtilityRequest::Issues {
            state: self.state,
            ticket: self.feed.ask(wake),
        }
    }

    /// Takes an answer that landed; whether one did.
    pub fn take_answer(&mut self) -> bool {
        let Some(answer) = self.feed.take() else {
            return false;
        };
        match answer {
            Fetched::Ready(list) => {
                self.list = Some(list);
                self.error = None;
                self.unsupported = false;
            }
            Fetched::Unsupported => {
                self.list = None;
                self.unsupported = true;
            }
            Fetched::Failed(error) => self.error = Some(error),
        }
        true
    }

    /// Whether a read is out.
    #[must_use]
    pub fn loading(&self) -> bool {
        self.feed.is_pending()
    }

    /// The loaded rows the search finds: key, title, scope, author or label.
    #[must_use]
    pub fn visible(&self) -> Vec<&IssueEntry> {
        let needle = parts::query(&self.search);
        self.list
            .iter()
            .flat_map(|list| &list.entries)
            .filter(|entry| {
                let login = entry
                    .author
                    .as_ref()
                    .map_or("", |author| author.login.as_str());
                parts::matches(
                    &needle,
                    &[&entry.display_key, &entry.title, &entry.scope, login],
                ) || entry
                    .labels
                    .iter()
                    .any(|label| parts::matches(&needle, &[&label.name]))
            })
            .collect()
    }

    /// Applies what the view handles itself; whether the host has work to do.
    pub fn reduce(&mut self, action: &IssueAction) -> bool {
        match action {
            IssueAction::Filter(state) => {
                if *state == self.state {
                    return false;
                }
                self.state = *state;
                self.list = None;
                self.error = None;
                true
            }
            IssueAction::ClearSearch => {
                self.search = TextEdit::default();
                false
            }
            _ => true,
        }
    }
}

/// The draft a thread started from an issue opens with.
#[must_use]
pub fn thread_prompt(entry: &IssueEntry) -> String {
    let mut prompt = format!("Work on {}: {}", entry.display_key, entry.title);
    if !entry.url.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(&entry.url);
    }
    prompt
}

/// The state glyph (`issueStatePresentation`): open in the open ink, done in the merged ink,
/// closed any other way in the draft's grey, named as the tracker names the state.
fn state_glyph(entry: &IssueEntry, palette: &Palette) -> (&'static Icon, rune::Color, String) {
    let name = |fallback: &str| {
        if entry.state.name.is_empty() {
            fallback.to_owned()
        } else {
            entry.state.name.clone()
        }
    };
    if entry.state.category != IssueCategory::Closed {
        (&icons::CIRCLE_DOT, open_ink(palette), name("Open"))
    } else if entry.state.closed_undone() {
        (&icons::CIRCLE_SLASH, draft_ink(palette), name("Closed"))
    } else {
        (&icons::CIRCLE_CHECK, merged_ink(palette), name("Closed"))
    }
}

/// The tracker's own name (`issueTrackerPresentation`).
fn tracker_name(tracker: &str) -> String {
    match tracker {
        "github" => "GitHub".to_owned(),
        "gitlab" => "GitLab".to_owned(),
        "bitbucket" => "Bitbucket".to_owned(),
        "azure-devops" => "Azure DevOps".to_owned(),
        "linear" => "Linear".to_owned(),
        "jira" => "Jira".to_owned(),
        other => other.to_owned(),
    }
}

fn issue_row<S: 'static>(
    entry: &IssueEntry,
    show_scope: bool,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let key = format!("issues/row/{}/{}/{}", entry.tracker, entry.scope, entry.key);
    let (glyph_icon, ink, state) = state_glyph(entry, palette);
    let mut status = row().gap(6.0).center_y();
    if !entry.assignees.is_empty() {
        status =
            status.child(
                row()
                    .key(format!("{key}/assignees"))
                    .gap(2.0)
                    .center_y()
                    .children(entry.assignees.iter().take(3).map(|assignee| {
                        avatar(&assignee.login, palette).help(assignee.login.clone())
                    })),
            );
    }
    if entry.comment_count > 0 {
        status = status.child(
            row()
                .key(format!("{key}/comments"))
                .label(format!("{} comments", entry.comment_count))
                .gap(2.0)
                .center_y()
                .child(crate::view::glyph(
                    &icons::MESSAGE_SQUARE,
                    12.0,
                    palette.muted,
                ))
                .child(
                    text(entry.comment_count.to_string())
                        .font(type_::MICRO)
                        .color(palette.muted),
                ),
        );
    }
    let mut meta = vec![author(
        format!("{key}/author"),
        entry.author.as_ref().map(|author| author.login.as_str()),
        palette,
    )];
    if show_scope {
        meta.push(
            text(entry.scope.clone())
                .font(type_::MICRO)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    }
    meta.extend(labels(&key, &entry.labels, palette));
    let shows_status = !entry.assignees.is_empty() || entry.comment_count > 0;
    let lines = row_lines(
        &entry.display_key,
        &entry.title,
        Vec::new(),
        shows_status.then_some(status),
        meta,
        age(format!("{key}/age"), entry.updated_at, cx.now_ms, palette),
        palette,
    );
    let body = row_body::<S>(
        format!("{key}/open"),
        format!("{state} {}: {}", entry.display_key, entry.title),
        signal(
            format!("{key}/state"),
            (glyph_icon, ink, "Issue state"),
            16.0,
        )
        .label(state.clone())
        .help(state),
        lines,
        entry.url.clone(),
    );
    let action = match cx.links.issue(entry) {
        Some(thread_id) => quick_action(
            format!("{key}/thread"),
            "Open thread",
            bind.send(IssueAction::OpenThread(thread_id.to_owned())),
            palette,
        ),
        None => quick_action(
            format!("{key}/start"),
            "Start thread",
            bind.send(IssueAction::StartThread {
                project_id: entry.project_id.clone(),
                prompt: thread_prompt(entry),
            }),
            palette,
        ),
    };
    row_frame(key, body, vec![action], palette)
}

fn group_section<S: 'static>(
    index: usize,
    group: IssueGroup<'_>,
    searching: bool,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let key = format!("issues/group/{index}");
    let name = tracker_name(&group.tracker.tracker);
    let host = if name.eq_ignore_ascii_case(&group.tracker.host) {
        String::new()
    } else {
        format!("· {} ", group.tracker.host)
    };
    let projects = match group.tracker.project_count {
        1 => "1 project".to_owned(),
        count => format!("{count} projects"),
    };
    let detail = format!("{host}· {projects}");
    let heading = row()
        .key(format!("{key}/heading"))
        .w_full()
        .px(12.0)
        .gap(6.0)
        .center_y()
        .child(crate::view::glyph(&icons::CIRCLE_DOT, 14.0, palette.muted))
        .child(text(name).font(type_::LABEL).color(palette.muted))
        .child(
            text(detail)
                .font(type_::SMALL)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    let mut section = col().key(key.clone()).w_full().gap(4.0).child(heading);
    let note = |words: String| {
        text(words)
            .font(type_::BODY)
            .color(palette.muted)
            .wrap()
            .px(12.0)
    };
    if !group.tracker.configured {
        section =
            section.child(note(group.tracker.detail.clone().unwrap_or_else(|| {
                "This tracker cannot be read right now.".to_owned()
            })));
    } else if group.rows.is_empty() {
        section = section.child(note(if searching {
            "Nothing matches that.".to_owned()
        } else {
            "No issues under these filters.".to_owned()
        }));
    }
    let show_scope = group
        .rows
        .iter()
        .any(|entry| !entry.scope.eq_ignore_ascii_case(&group.rows[0].scope));
    section.children(
        group
            .rows
            .into_iter()
            .map(|entry| issue_row(entry, show_scope, cx, bind, palette)),
    )
}

fn toolbar<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let search = bind
        .field(
            &model.search,
            |model| &mut model.search,
            "Search issues",
            "Search issues",
        )
        .leading_icon(&icons::SEARCH)
        .build(&palette.kit());
    let mut states = segment_track("issues/state", "Filter by state", palette);
    for state in IssueStateFilter::ALL {
        states = states.child(
            segment(
                format!("issues/state/{}", state.wire()),
                state.label(),
                state == model.state,
                palette,
            )
            .on_press(bind.send(IssueAction::Filter(state))),
        );
    }
    row()
        .key("issues/toolbar")
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            row()
                .key("issues/search")
                .grow(1.0)
                .min_w(200.0)
                .child(search),
        )
        .child(states)
        .child(refresh_button(
            "issues/refresh",
            "Refresh issues",
            model.loading(),
            bind.send(IssueAction::Refresh),
            palette,
        ))
}

/// What shows before a listing arrives: unavailable, failed, or still loading.
fn placeholder<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    if model.unsupported {
        empty_state(
            "issues/unsupported",
            &icons::CIRCLE_DOT,
            "Issues unavailable",
            "Update this environment's T3 Code server to browse issues.",
            None,
            palette,
        )
    } else if let Some(error) = model.error.as_deref().filter(|_| !model.loading()) {
        empty_state(
            "issues/failed",
            &icons::TRIANGLE_ALERT,
            "Could not load issues",
            error,
            Some(parts::action_button(
                "issues/retry",
                "Retry",
                ButtonLook::Outline,
                true,
                bind.send(IssueAction::Refresh),
                palette,
            )),
            palette,
        )
    } else {
        ghost_rows("issues/loading", "Loading issues…", palette)
    }
}

fn no_match<S: 'static>(
    query: &str,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    row()
        .key("issues/no-match")
        .w_full()
        .px(12.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!("No issues match “{query}”."))
                .font(type_::BODY)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            crate::view::button(
                "issues/clear-search",
                "Clear search",
                ButtonLook::Ghost,
                palette,
            )
            .cursor(Cursor::Pointer)
            .on_press(bind.send(IssueAction::ClearSearch)),
        )
}

/// The view, filling its parent.
pub fn render<S: 'static>(
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let mut content = vec![toolbar(model, bind, palette)];
    let Some(list) = model.list.as_ref() else {
        content.push(placeholder(model, bind, palette));
        return page("issues", "Issues", content, palette);
    };
    if let Some(error) = model.error.as_deref() {
        content.push(banner(
            "issues/stale",
            Tone::Warning,
            "Showing the last issues loaded",
            error,
            palette,
        ));
    }
    for (index, error) in list.errors.iter().enumerate() {
        content.push(banner(
            &format!("issues/error/{index}"),
            Tone::Warning,
            &format!("Could not read {}", error.project_title),
            &error.message,
            palette,
        ));
    }
    let rows = model.visible();
    let groups = list.groups(&rows);
    if groups.is_empty() {
        content.push(if cx.projects == 0 {
            empty_state(
                "issues/empty",
                &icons::FOLDER_PLUS,
                "No projects in this workspace",
                "Add a project, and the issues from its tracker appear here.",
                None,
                palette,
            )
        } else {
            empty_state(
                "issues/empty",
                &icons::CIRCLE_DOT,
                "No trackers to read",
                "Add a project whose remote is on a supported tracker.",
                None,
                palette,
            )
        });
        return page("issues", "Issues", content, palette);
    }
    let searching = !model.search.text.trim().is_empty();
    if searching && rows.is_empty() {
        content.push(no_match(model.search.text.trim(), bind, palette));
    }
    content.push(
        col().key("issues/groups").w_full().gap(16.0).children(
            groups
                .into_iter()
                .enumerate()
                .map(|(index, group)| group_section(index, group, searching, cx, bind, palette)),
        ),
    );
    page("issues", "Issues", content, palette)
}

/// Reads the listing for the view's state.
pub fn load(app: &mut App) {
    let wake = super::workspace::utility_wake(app);
    let request = app.issues.request(wake);
    app.send(UiCommand::Utility(request));
}

/// Where the view's actions go.
pub fn dispatch(app: &mut App, action: IssueAction) {
    if !app.issues.reduce(&action) {
        return;
    }
    match action {
        IssueAction::Filter(_) | IssueAction::Refresh => load(app),
        IssueAction::OpenThread(thread_id) => {
            app.close_panel();
            app.select_thread(&thread_id);
        }
        IssueAction::StartThread { project_id, prompt } => {
            // Without a ready provider no thread starts; the notice says so and the list stays.
            let before = app.ui.selected_thread.clone();
            app.new_thread_in(&project_id);
            if app.ui.selected_thread != before {
                app.close_panel();
                app.draft = TextEdit::new(&prompt);
            }
        }
        IssueAction::ClearSearch => {}
    }
}
