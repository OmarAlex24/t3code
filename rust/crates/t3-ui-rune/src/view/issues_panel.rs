//! The Issues view (`_chat.issues.tsx`): every project's issues from `issues.list`, filtered by
//! state and searched in place, in one section per tracker account. A row opens its issue
//! (`issues.detail`) beside a compact list, where it can be read, commented on (`issues.comment`)
//! and worked on in a thread; only the issue's own link leaves for its tracker.

use rune::{Align, Color, Cursor, El, Icon, ScrollSpec, TextEdit, Tx, col, el, row, text};
use rune_kit::{Kit, Markdown, TextArea};
use t3_client_runtime::utility_rpc::{
    Feed, Fetched, HostSummary, IssueCategory, IssueDetail, IssueEntry, IssueGroup, IssueList,
    IssueRef, IssueSort, IssueState, IssueStateFilter, UtilityRequest, Wake,
};
use t3_client_runtime::view_model::age_label;

use super::pull_requests_panel::{
    Context, age, author, avatar, draft_ink, ghost_rows, label_chip, labels, menu_button,
    menu_item, menu_popup, menu_section, merged_ink, open_ink, open_link, page, quick_action,
    refresh_button, row_body, row_frame, row_lines, signal,
};
use crate::app::{App, UiCommand};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{self, Bind, Tone, banner, empty_state, fade, link_chip};
use crate::view::{ButtonLook, glyph, icon_button, syntax, timeline};

/// The list beside an open item (`~360–400pt`), before it gives way on a narrow window.
pub const LIST_WIDTH: f32 = 380.0;

/// The Issues view's open menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueMenu {
    /// `Sort issues`.
    Sort,
    /// `Filters`, with the submenu unfolded inside it.
    Filters(Option<FilterSection>),
    /// The open issue's state.
    State,
}

/// A submenu of the Filters menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterSection {
    /// Open, closed or both.
    State,
    /// Which projects' issues are listed.
    Projects,
}

/// What the Issues view asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IssueAction {
    /// List another state.
    Filter(IssueStateFilter),
    /// Order the list another way.
    Sort(IssueSort),
    /// Show or hide one project's issues.
    ToggleProject(String),
    /// List every project's issues again.
    ShowAllProjects,
    /// Open a menu, or close it when it is the one open.
    ToggleMenu(IssueMenu),
    /// Close the open menu.
    CloseMenu,
    /// Move the open issue to one of its states, by name.
    SetState(String),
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
    /// Open the listed issue with this [`IssueEntry::link_key`] beside the list.
    Select(String),
    /// Close the open issue; the list fills the view again.
    CloseDetail,
    /// Read the open issue again from its tracker.
    RefreshDetail,
    /// Fold or unfold the open issue's description.
    ToggleDescription,
    /// Post the comment being written.
    Comment,
}

/// The view's model: the filter and search, the last listing, and the issue open beside it.
#[derive(Default)]
pub struct IssuesPanel {
    /// The state listed.
    pub state: IssueStateFilter,
    /// Which issues come first.
    pub sort: IssueSort,
    /// The projects whose issues are left out.
    pub hidden_projects: Vec<String>,
    /// The open menu.
    pub menu: Option<IssueMenu>,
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
    /// The issue open beside the list, as its row listed it.
    pub selected: Option<IssueEntry>,
    /// The open issue, once `issues.detail` answered.
    pub detail: Option<IssueDetail>,
    /// Why the last detail read failed.
    pub detail_error: Option<String>,
    /// Where detail reads land.
    pub detail_feed: Feed<IssueDetail>,
    /// Whether the description is folded away.
    pub description_folded: bool,
    /// The comment being written.
    pub comment: TextEdit,
    /// Why the last comment did not post.
    pub comment_error: Option<String>,
    /// Where posted comments land.
    pub comment_feed: Feed<()>,
    /// Why the last state change did not land.
    pub state_error: Option<String>,
    /// Where state changes land.
    pub state_feed: Feed<()>,
}

fn comment_field(model: &mut IssuesPanel) -> &mut TextEdit {
    &mut model.comment
}

impl IssuesPanel {
    /// Asks for the listing; the request goes to the runtime thread.
    pub fn request(&mut self, wake: Option<Wake>) -> UtilityRequest {
        UtilityRequest::Issues {
            state: self.state,
            sort: self.sort,
            hidden_projects: self.hidden_projects.clone(),
            ticket: self.feed.ask(wake),
        }
    }

    /// Asks for the open issue's detail, when one is open.
    pub fn detail_request(&self, refresh: bool, wake: Option<Wake>) -> Option<UtilityRequest> {
        let entry = self.selected.as_ref()?;
        Some(UtilityRequest::IssueDetail {
            issue: IssueRef::of(entry),
            refresh,
            ticket: self.detail_feed.ask(wake),
        })
    }

    /// Asks to post the comment being written, when it can be.
    pub fn comment_request(&self, wake: Option<Wake>) -> Option<UtilityRequest> {
        if !self.can_send_comment() {
            return None;
        }
        Some(UtilityRequest::IssueComment {
            issue: IssueRef::of(self.selected.as_ref()?),
            body: self.comment.text.trim().to_owned(),
            ticket: self.comment_feed.ask(wake),
        })
    }

    /// Asks to move the open issue to `state`, when it can move there and no move is on its way.
    pub fn set_state_request(&self, state: &str, wake: Option<Wake>) -> Option<UtilityRequest> {
        let detail = self.detail.as_ref()?;
        let known = detail
            .other_states()
            .iter()
            .any(|option| option.name == state);
        if !known || self.state_feed.is_pending() {
            return None;
        }
        Some(UtilityRequest::IssueSetState {
            issue: IssueRef::of(self.selected.as_ref()?),
            state: state.to_owned(),
            ticket: self.state_feed.ask(wake),
        })
    }

    /// Takes the answer to a state change: `Some(true)` once it landed.
    fn take_state(&mut self) -> Option<bool> {
        let moved = match self.state_feed.take()? {
            Fetched::Ready(()) => {
                self.state_error = None;
                true
            }
            Fetched::Unsupported => {
                self.state_error = Some(
                    "Update this environment's T3 Code server to change issue states here.".into(),
                );
                false
            }
            Fetched::Failed(error) => {
                self.state_error = Some(error);
                false
            }
        };
        Some(moved)
    }

    /// The filters that narrow the list from its defaults (`IssueFiltersMenu`'s count).
    #[must_use]
    pub fn filter_count(&self) -> usize {
        usize::from(self.state != IssueStateFilter::Open)
            + usize::from(!self.hidden_projects.is_empty())
    }

    /// Takes a listing that landed; whether one did.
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

    /// Takes a detail that landed for the open issue; whether one did.
    fn take_detail(&mut self) -> bool {
        let Some(answer) = self.detail_feed.take() else {
            return false;
        };
        let Some(entry) = self.selected.as_ref() else {
            return true;
        };
        match answer {
            Fetched::Ready(detail)
                if detail.display_key == entry.display_key
                    && detail.scope.eq_ignore_ascii_case(&entry.scope) =>
            {
                self.detail = Some(detail);
                self.detail_error = None;
            }
            Fetched::Ready(_) => {}
            Fetched::Unsupported => {
                self.detail_error =
                    Some("Update this environment's T3 Code server to read issues here.".into());
            }
            Fetched::Failed(error) => self.detail_error = Some(error),
        }
        true
    }

    /// Takes the answer to a posted comment: `Some(true)` once it posted.
    fn take_comment(&mut self) -> Option<bool> {
        let posted = match self.comment_feed.take()? {
            Fetched::Ready(()) => {
                self.comment = TextEdit::default();
                self.comment_error = None;
                true
            }
            Fetched::Unsupported => {
                self.comment_error =
                    Some("Update this environment's T3 Code server to comment here.".into());
                false
            }
            Fetched::Failed(error) => {
                self.comment_error = Some(error);
                false
            }
        };
        Some(posted)
    }

    /// Whether a read is out.
    #[must_use]
    pub fn loading(&self) -> bool {
        self.feed.is_pending()
    }

    /// Whether a comment can be sent now: something written, on an issue that takes comments,
    /// with no other still on its way.
    #[must_use]
    pub fn can_send_comment(&self) -> bool {
        self.detail.as_ref().is_some_and(IssueDetail::can_comment)
            && !self.comment.text.trim().is_empty()
            && !self.comment_feed.is_pending()
    }

    /// The loaded rows of the projects shown that the search finds (key, title, scope, author or
    /// label), in the chosen order.
    #[must_use]
    pub fn visible(&self) -> Vec<&IssueEntry> {
        let needle = parts::query(&self.search);
        let mut rows: Vec<&IssueEntry> = self
            .list
            .iter()
            .flat_map(|list| &list.entries)
            .filter(|entry| !self.hidden_projects.contains(&entry.project_id))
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
            .collect();
        if self.sort == IssueSort::Created {
            rows.sort_by_key(|entry| std::cmp::Reverse(entry.created_at.or(entry.updated_at)));
        }
        rows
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
            IssueAction::Sort(sort) => {
                if *sort == self.sort {
                    return false;
                }
                self.sort = *sort;
                true
            }
            IssueAction::ToggleProject(project_id) => {
                if let Some(at) = self.hidden_projects.iter().position(|id| id == project_id) {
                    self.hidden_projects.remove(at);
                } else {
                    self.hidden_projects.push(project_id.clone());
                }
                true
            }
            IssueAction::ShowAllProjects => {
                if self.hidden_projects.is_empty() {
                    return false;
                }
                self.hidden_projects.clear();
                true
            }
            IssueAction::ToggleMenu(menu) => {
                self.menu = if self.menu == Some(*menu) {
                    None
                } else {
                    Some(*menu)
                };
                false
            }
            IssueAction::CloseMenu => {
                self.menu = None;
                false
            }
            IssueAction::SetState(_) => {
                self.menu = None;
                true
            }
            IssueAction::ClearSearch => {
                self.search = TextEdit::default();
                false
            }
            IssueAction::Select(link) => {
                let Some(entry) = self
                    .list
                    .iter()
                    .flat_map(|list| &list.entries)
                    .find(|entry| entry.link_key() == *link)
                else {
                    return false;
                };
                if self.selected.as_ref() == Some(entry) {
                    return false;
                }
                self.selected = Some(entry.clone());
                self.close_detail();
                true
            }
            IssueAction::CloseDetail => {
                self.selected = None;
                self.close_detail();
                false
            }
            IssueAction::ToggleDescription => {
                self.description_folded = !self.description_folded;
                false
            }
            IssueAction::Comment => self.can_send_comment(),
            _ => true,
        }
    }

    /// Forgets the open issue's detail and draft, as another opens or it closes.
    fn close_detail(&mut self) {
        self.detail = None;
        self.detail_error = None;
        self.state_error = None;
        if self.menu == Some(IssueMenu::State) {
            self.menu = None;
        }
        self.description_folded = false;
        self.comment = TextEdit::default();
        self.comment_error = None;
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
fn state_glyph(state: &IssueState, palette: &Palette) -> (&'static Icon, Color, String) {
    let name = |fallback: &str| {
        if state.name.is_empty() {
            fallback.to_owned()
        } else {
            state.name.clone()
        }
    };
    if state.category != IssueCategory::Closed {
        (&icons::CIRCLE_DOT, open_ink(palette), name("Open"))
    } else if state.closed_undone() {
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

/// The row's key, which its parts' keys extend.
fn row_key(entry: &IssueEntry) -> String {
    format!("issues/row/{}/{}/{}", entry.tracker, entry.scope, entry.key)
}

/// A row's state glyph, its state as tooltip and accessible name.
fn row_signal(key: &str, entry: &IssueEntry, size: f32, palette: &Palette) -> El {
    let (glyph_icon, ink, state) = state_glyph(&entry.state, palette);
    signal(
        format!("{key}/state"),
        (glyph_icon, ink, "Issue state"),
        size,
    )
    .label(state.clone())
    .help(state)
}

/// A press that opens `entry` beside the list.
fn select<S: 'static>(
    entry: &IssueEntry,
    bind: Bind<S, IssuesPanel, IssueAction>,
) -> impl Fn(&mut S, &mut Tx) + 'static {
    let open = bind.send(IssueAction::Select(entry.link_key()));
    move |state: &mut S, _: &mut Tx| open(state)
}

/// Start thread, or Open thread once one works on the issue.
fn thread_action<S: 'static>(
    key: &str,
    entry: &IssueEntry,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    match cx.links.issue(entry) {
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
    }
}

fn issue_row<S: 'static>(
    entry: &IssueEntry,
    show_scope: bool,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let key = row_key(entry);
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
                .child(glyph(&icons::MESSAGE_SQUARE, 12.0, palette.muted))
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
        meta.push(scope_text(entry, palette));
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
        format!("{}: {}", entry.display_key, entry.title),
        row_signal(&key, entry, 16.0, palette),
        lines,
        select(entry, bind),
    );
    let action = thread_action(&key, entry, cx, bind, palette);
    row_frame(key, body, vec![action], palette)
}

fn scope_text(entry: &IssueEntry, palette: &Palette) -> El {
    text(entry.scope.clone())
        .font(type_::MICRO)
        .color(palette.muted)
        .truncate()
        .min_w(0.0)
        .shrink()
}

/// A row of the list beside an open issue: number and title over author, scope and age, the
/// open one held in a tonal fill.
fn compact_row<S: 'static>(
    entry: &IssueEntry,
    selected: bool,
    show_scope: bool,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let key = row_key(entry);
    let title = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text(entry.display_key.clone())
                .font(type_::MONO_SMALL)
                .color(palette.muted),
        )
        .child(
            text(entry.title.clone())
                .font(type_::BODY)
                .color(palette.foreground)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    let meta = row()
        .w_full()
        .min_h(16.0)
        .gap(6.0)
        .center_y()
        .child(author(
            format!("{key}/author"),
            entry.author.as_ref().map(|author| author.login.as_str()),
            palette,
        ))
        .children(show_scope.then(|| scope_text(entry, palette)))
        .child(el().grow(1.0).h(1.0))
        .children(age(
            format!("{key}/age"),
            entry.updated_at,
            cx.now_ms,
            palette,
        ));
    let lines = col().grow(1.0).min_w(0.0).gap(2.0).child(title).child(meta);
    let body = row_body::<S>(
        format!("{key}/open"),
        format!("{}: {}", entry.display_key, entry.title),
        row_signal(&key, entry, 14.0, palette),
        lines,
        select(entry, bind),
    );
    let frame = row()
        .key(key)
        .w_full()
        .radius(metrics::RADIUS_MD)
        .checked(selected)
        .hover_group()
        .child(body);
    if selected {
        frame.fill(selection(palette))
    } else {
        frame.hover_fill(fade(palette.accent, 0.6))
    }
}

/// The open row's fill: the foreground laid thinly over the page, clear in both appearances.
pub fn selection(palette: &Palette) -> Color {
    palette
        .foreground
        .alpha(if palette.dark { 0.09 } else { 0.06 })
}

/// A tracker account's heading: `GitHub · github.com · 2 projects`.
fn tracker_heading(key: &str, tracker: &HostSummary, palette: &Palette) -> El {
    let name = tracker_name(&tracker.tracker);
    let host = if name.eq_ignore_ascii_case(&tracker.host) {
        String::new()
    } else {
        format!("· {} ", tracker.host)
    };
    let projects = match tracker.project_count {
        1 => "1 project".to_owned(),
        count => format!("{count} projects"),
    };
    row()
        .key(format!("{key}/heading"))
        .w_full()
        .px(12.0)
        .gap(6.0)
        .center_y()
        .child(glyph(&icons::CIRCLE_DOT, 14.0, palette.muted))
        .child(text(name).font(type_::LABEL).color(palette.muted))
        .child(
            text(format!("{host}· {projects}"))
                .font(type_::SMALL)
                .color(palette.muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        )
}

/// What a tracker section says instead of rows: unconfigured, or nothing matches.
fn group_note(group: &IssueGroup<'_>, searching: bool, palette: &Palette) -> Option<El> {
    let words = if !group.tracker.configured {
        group
            .tracker
            .detail
            .clone()
            .unwrap_or_else(|| "This tracker cannot be read right now.".to_owned())
    } else if group.rows.is_empty() {
        if searching {
            "Nothing matches that.".to_owned()
        } else {
            "No issues under these filters.".to_owned()
        }
    } else {
        return None;
    };
    Some(
        text(words)
            .font(type_::BODY)
            .color(palette.muted)
            .wrap()
            .px(12.0),
    )
}

fn shows_scope(group: &IssueGroup<'_>) -> bool {
    group
        .rows
        .iter()
        .any(|entry| !entry.scope.eq_ignore_ascii_case(&group.rows[0].scope))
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
    let show_scope = shows_scope(&group);
    col()
        .key(key.clone())
        .w_full()
        .gap(4.0)
        .child(tracker_heading(&key, &group.tracker, palette))
        .children(group_note(&group, searching, palette))
        .children(
            group
                .rows
                .into_iter()
                .map(|entry| issue_row(entry, show_scope, cx, bind, palette)),
        )
}

fn search_field<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    bind.field(
        &model.search,
        |model| &mut model.search,
        "Search issues",
        "Search issues",
    )
    .leading_icon(&icons::SEARCH)
    .build(&palette.kit())
}

/// `↕ Sort` (`PullRequestCompactFilterMenu outlined`): opens the Sort issues menu.
fn sort_button<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    menu_button(
        "issues/sort",
        &format!("Sort issues: {}", model.sort.label()),
        &icons::ARROW_DOWN_UP,
        Some("Sort"),
        0,
        model.menu == Some(IssueMenu::Sort),
        palette,
    )
    .on_press(bind.send(IssueAction::ToggleMenu(IssueMenu::Sort)))
}

/// `Filters` (`IssueFiltersMenu`), counting the filters that narrow the list.
fn filters_button<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let open = matches!(model.menu, Some(IssueMenu::Filters(_)));
    menu_button(
        "issues/filters",
        "Filters",
        &icons::LIST_FILTER,
        Some("Filters"),
        model.filter_count(),
        open,
        palette,
    )
    .on_press(bind.send(IssueAction::ToggleMenu(IssueMenu::Filters(None))))
}

/// The state filter's glyph (`STATE_TABS`).
fn state_filter_icon(state: IssueStateFilter) -> &'static Icon {
    match state {
        IssueStateFilter::Open => &icons::CIRCLE_DOT,
        IssueStateFilter::Closed => &icons::CIRCLE_CHECK,
        IssueStateFilter::All => &icons::LAYERS,
    }
}

/// The Sort issues menu (`SORT_OPTIONS`), under its trigger's start.
fn sort_menu<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let items = IssueSort::ALL
        .into_iter()
        .map(|sort| {
            let icon = match sort {
                IssueSort::Updated => &icons::CLOCK,
                IssueSort::Created => &icons::CALENDAR_ARROW_DOWN,
            };
            menu_item(
                format!("issues/sort/{}", sort.wire()),
                sort.label(),
                Some((icon, palette.muted)),
                sort == model.sort,
                false,
                palette,
            )
            .on_press(bind.send(IssueAction::Sort(sort)))
        })
        .collect();
    menu_popup(
        "issues/sort/menu",
        "issues/sort",
        "Sort issues",
        Align::Start,
        176.0,
        items,
        bind.send(IssueAction::CloseMenu),
        palette,
    )
}

/// The Filters menu (`IssueFiltersMenu`): State and Projects, each unfolding its choices in place.
fn filters_menu<S: 'static>(
    model: &IssuesPanel,
    section: Option<FilterSection>,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let state_open = section == Some(FilterSection::State);
    let mut items = vec![
        menu_section(
            "issues/filters/state",
            state_filter_icon(model.state),
            "State",
            model.state.label(),
            state_open,
            palette,
        )
        .on_press(bind.send(IssueAction::ToggleMenu(IssueMenu::Filters(
            (!state_open).then_some(FilterSection::State),
        )))),
    ];
    if state_open {
        items.extend(IssueStateFilter::ALL.into_iter().map(|state| {
            menu_item(
                format!("issues/filters/state/{}", state.wire()),
                state.label(),
                Some((state_filter_icon(state), palette.muted)),
                state == model.state,
                false,
                palette,
            )
            .pl(24.0)
            .on_press(bind.send(IssueAction::Filter(state)))
        }));
    }
    if !cx.projects.is_empty() || !model.hidden_projects.is_empty() {
        let projects_open = section == Some(FilterSection::Projects);
        let value = match model.hidden_projects.len() {
            0 => "All projects".to_owned(),
            hidden => format!("{hidden} hidden"),
        };
        items.push(
            menu_section(
                "issues/filters/projects",
                &icons::FOLDER_GIT_2,
                "Projects",
                &value,
                projects_open,
                palette,
            )
            .on_press(bind.send(IssueAction::ToggleMenu(IssueMenu::Filters(
                (!projects_open).then_some(FilterSection::Projects),
            )))),
        );
        if projects_open {
            items.push(
                menu_item(
                    "issues/filters/projects/all".to_owned(),
                    "Show all",
                    Some((&icons::LAYERS, palette.muted)),
                    model.hidden_projects.is_empty(),
                    true,
                    palette,
                )
                .pl(24.0)
                .on_press(bind.send(IssueAction::ShowAllProjects)),
            );
            items.extend(cx.projects.iter().map(|(id, title)| {
                menu_item(
                    format!("issues/filters/projects/{id}"),
                    title,
                    Some((&icons::FOLDER, palette.muted)),
                    !model.hidden_projects.contains(id),
                    true,
                    palette,
                )
                .pl(24.0)
                .on_press(bind.send(IssueAction::ToggleProject(id.clone())))
            }));
        }
    }
    menu_popup(
        "issues/filters/menu",
        "issues/filters",
        "Filters",
        Align::End,
        240.0,
        items,
        bind.send(IssueAction::CloseMenu),
        palette,
    )
}

/// The open issue's state menu (`stateControl`): every other state it can move to, under the pill.
fn state_menu<S: 'static>(
    detail: &IssueDetail,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let items = detail
        .other_states()
        .into_iter()
        .map(|state| {
            let (glyph_icon, ink, name) = state_glyph(state, palette);
            menu_item(
                format!("issues/detail/state/{name}"),
                &name,
                Some((glyph_icon, ink)),
                false,
                false,
                palette,
            )
            .on_press(bind.send(IssueAction::SetState(state.name.clone())))
        })
        .collect();
    menu_popup(
        "issues/detail/state/menu",
        "issues/detail/state",
        "Move to state",
        Align::End,
        176.0,
        items,
        bind.send(IssueAction::CloseMenu),
        palette,
    )
}

/// The open menu, hung from its trigger.
fn open_menu<S: 'static>(
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> Option<El> {
    match model.menu? {
        IssueMenu::Sort => Some(sort_menu(model, bind, palette)),
        IssueMenu::Filters(section) => Some(filters_menu(model, section, cx, bind, palette)),
        IssueMenu::State => model
            .detail
            .as_ref()
            .filter(|detail| detail.can_set_state())
            .map(|detail| state_menu(detail, bind, palette)),
    }
}

fn refresh_list<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    refresh_button(
        "issues/refresh",
        "Refresh issues",
        model.loading(),
        bind.send(IssueAction::Refresh),
        palette,
    )
}

fn toolbar<S: 'static>(
    model: &IssuesPanel,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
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
                .child(search_field(model, bind, palette)),
        )
        .child(sort_button(model, bind, palette))
        .child(filters_button(model, bind, palette))
        .child(refresh_list(model, bind, palette))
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

/// The banners over a listing: a stale list, and projects that could not be read.
fn list_banners(model: &IssuesPanel, list: &IssueList, palette: &Palette) -> Vec<El> {
    let mut banners = Vec::new();
    if let Some(error) = model.error.as_deref() {
        banners.push(banner(
            "issues/stale",
            Tone::Warning,
            "Showing the last issues loaded",
            error,
            palette,
        ));
    }
    for (index, error) in list.errors.iter().enumerate() {
        banners.push(banner(
            &format!("issues/error/{index}"),
            Tone::Warning,
            &format!("Could not read {}", error.project_title),
            &error.message,
            palette,
        ));
    }
    banners
}

/// The empty state of a listing without trackers.
fn no_trackers(cx: Context<'_>, palette: &Palette) -> El {
    if cx.projects.is_empty() {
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
    }
}

/// The view, filling its parent: the list, or with an issue open the list beside it.
pub fn render<S: 'static>(
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let view = match model.selected.as_ref() {
        Some(entry) => row()
            .key("issues")
            .role("region")
            .label("Issues")
            .w_full()
            .h_full()
            .fill(palette.background)
            .child(list_pane(model, cx, bind, palette))
            .child(detail_pane(entry, model, cx, bind, palette)),
        None => page(
            "issues",
            "Issues",
            list_page(model, cx, bind, palette),
            palette,
        ),
    };
    // Outside the scrolling list, so nothing clips it.
    view.children(open_menu(model, cx, bind, palette))
}

/// The full-width list: the toolbar, then each tracker's section or what stands in for them.
fn list_page<S: 'static>(
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> Vec<El> {
    let mut content = vec![toolbar(model, bind, palette)];
    let Some(list) = model.list.as_ref() else {
        content.push(placeholder(model, bind, palette));
        return content;
    };
    content.extend(list_banners(model, list, palette));
    let rows = model.visible();
    let groups = list.groups(&rows);
    if groups.is_empty() {
        content.push(no_trackers(cx, palette));
        return content;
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
    content
}

/// The list beside an open issue: its header with the way back to the full list, the search,
/// the state track and Refresh, then the compact rows per tracker.
fn list_pane<S: 'static>(
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let header = row()
        .key("issues/list/header")
        .w_full()
        .h(44.0)
        .pl(16.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .child(
            text("Issues")
                .font(type_::BODY_MEDIUM)
                .color(palette.foreground),
        )
        .children(model.list.as_ref().map(|_| {
            text(model.visible().len().to_string())
                .font(type_::SMALL)
                .color(palette.muted)
        }))
        .child(el().grow(1.0).h(1.0))
        .child(
            icon_button(
                "issues/close-detail",
                "Close the issue",
                &icons::PANEL_RIGHT,
                palette,
            )
            .help("Close the issue".to_owned())
            .cursor(Cursor::Pointer)
            .on_press(bind.send(IssueAction::CloseDetail)),
        );
    let controls = col()
        .key("issues/list/controls")
        .w_full()
        .px(12.0)
        .pb(8.0)
        .gap(8.0)
        .child(search_field(model, bind, palette))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(sort_button(model, bind, palette))
                .child(filters_button(model, bind, palette))
                .child(el().grow(1.0).h(1.0))
                .child(refresh_list(model, bind, palette)),
        );
    col()
        .key("issues/list")
        .role("navigation")
        .label("Issues")
        .w(LIST_WIDTH)
        .min_w(240.0)
        .shrink()
        .h_full()
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.border)
        .child(header)
        .child(controls)
        .child(
            col()
                .key("issues/list/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(16.0)
                .child(compact_rows(model, cx, bind, palette)),
        )
}

/// The compact rows per tracker, or what stands in for them.
fn compact_rows<S: 'static>(
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let mut rows = col()
        .key("issues/list/rows")
        .w_full()
        .px(8.0)
        .pt(4.0)
        .pb(16.0)
        .gap(2.0);
    match model.list.as_ref() {
        None => rows = rows.child(placeholder(model, bind, palette)),
        Some(list) => {
            rows = rows.children(list_banners(model, list, palette));
            let visible = model.visible();
            let searching = !model.search.text.trim().is_empty();
            if searching && visible.is_empty() {
                rows = rows.child(no_match(model.search.text.trim(), bind, palette));
            }
            for (index, group) in list.groups(&visible).into_iter().enumerate() {
                let key = format!("issues/group/{index}");
                let show_scope = shows_scope(&group);
                let selected = model.selected.as_ref();
                rows = rows.child(
                    col()
                        .key(key.clone())
                        .w_full()
                        .gap(2.0)
                        .pt(if index == 0 { 0.0 } else { 12.0 })
                        .child(tracker_heading(&key, &group.tracker, palette).pb(4.0))
                        .children(group_note(&group, searching, palette))
                        .children(group.rows.iter().map(|entry| {
                            compact_row(
                                entry,
                                selected == Some(*entry),
                                show_scope,
                                cx,
                                bind,
                                palette,
                            )
                        })),
                );
            }
        }
    }
    rows
}

/// A detail's status pill (`⊙ Open`): the state glyph and its name in the state's ink on its
/// tint. With `menu` (whether it is open) it is the state menu's trigger, ending in a chevron.
pub fn status_pill(
    key: &str,
    (glyph_icon, ink, name): (&'static Icon, Color, &str),
    menu: Option<bool>,
) -> El {
    let pill = row()
        .key(key.to_owned())
        .h(22.0)
        .pl(6.0)
        .pr(8.0)
        .gap(4.0)
        .center_y()
        .radius(11.0)
        .fill(ink.alpha(0.12))
        .child(glyph(glyph_icon, 14.0, ink))
        .child(text(name.to_owned()).font(type_::SMALL_MEDIUM).color(ink));
    let Some(open) = menu else {
        return pill.role("status").label(format!("State: {name}"));
    };
    let pill = pill
        .role("button")
        .label(format!("Issue state, {name}"))
        .has_popup(rune::HasPopup::Menu)
        .expanded(open)
        .pr(6.0)
        .hover_fill(ink.alpha(0.2))
        .child(glyph(&icons::CHEVRON_DOWN, 12.0, fade(ink, 0.8)));
    crate::view::control_feel(if open {
        pill.fill(ink.alpha(0.2))
    } else {
        pill
    })
}

/// The detail's top strip: the key, `owner/repo #946 ↗` out to the tracker, then the state,
/// the thread action and Refresh.
fn strip<S: 'static>(
    entry: &IssueEntry,
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let detail = model.detail.as_ref();
    let url = detail.map_or(&entry.url, |detail| &detail.url).clone();
    let state = detail.map_or(&entry.state, |detail| &detail.state);
    let (glyph_icon, state_ink, name) = state_glyph(state, palette);
    let movable = detail.is_some_and(IssueDetail::can_set_state);
    let mut pill = status_pill(
        "issues/detail/state",
        (glyph_icon, state_ink, &name),
        movable.then_some(model.menu == Some(IssueMenu::State)),
    );
    if movable {
        pill = parts::when_enabled(
            pill,
            !model.state_feed.is_pending(),
            bind.send(IssueAction::ToggleMenu(IssueMenu::State)),
        );
    }
    let tracker = tracker_name(&entry.tracker);
    let link = link_chip(
        "issues/detail/link",
        &format!("{} {}", entry.scope, entry.display_key),
        palette,
    )
    .label(format!("Open {} on {tracker}", entry.display_key))
    .help(format!("Open on {tracker}"))
    .on_press_tx(open_link::<S>(url))
    .min_w(0.0)
    .shrink();
    row()
        .key("issues/detail/strip")
        .w_full()
        .h(44.0)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            text(entry.display_key.clone())
                .key("issues/detail/key")
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground),
        )
        .child(link)
        .child(el().grow(1.0).min_w(8.0).h(1.0))
        .child(pill)
        .child(thread_action("issues/detail", entry, cx, bind, palette))
        .child(refresh_button(
            "issues/detail/refresh",
            "Refresh issue",
            model.detail_feed.is_pending(),
            bind.send(IssueAction::RefreshDetail),
            palette,
        ))
}

/// A `Labels` / `Assignees` line (`PullRequestMetaRow`): its name, after `icon` when it has one,
/// in a `width`-point column, then what it holds or `None`.
pub fn meta_row(
    key: &str,
    icon: Option<&'static Icon>,
    name: &str,
    width: f32,
    items: Vec<El>,
    palette: &Palette,
) -> El {
    let mut values = row().grow(1.0).min_w(0.0).gap(4.0).center_y().flex_wrap();
    values = if items.is_empty() {
        values.child(text("None").font(type_::SMALL).color(palette.muted))
    } else {
        values.children(items)
    };
    row()
        .key(key.to_owned())
        .w_full()
        .min_h(22.0)
        .gap(8.0)
        .center_y()
        .child(
            row()
                .w(width)
                .shrink()
                .gap(6.0)
                .center_y()
                .children(icon.map(|icon| glyph(icon, 14.0, palette.muted)))
                .child(
                    text(name.to_owned())
                        .font(type_::SMALL)
                        .color(palette.muted),
                ),
        )
        .child(values)
}

/// Markdown the way the chat draws it, its fenced code on the code surface.
pub fn markdown(body: &str, kit: &Kit, palette: &Palette) -> El {
    let style = timeline::markdown_style(kit, palette, palette.foreground.alpha(0.9))
        .code_block(palette.code, palette.border);
    Markdown::new(body.to_owned())
        .selectable(true)
        .wrap_anywhere(true)
        .wrap_code(true)
        .highlighter(syntax::highlighter(palette.dark))
        .style(style)
        .build(kit)
}

/// A section heading in the detail (`PullRequestSection`).
fn section_heading(key: &str, title: &str, palette: &Palette) -> El {
    text(title.to_owned())
        .key(key.to_owned())
        .font(type_::SMALL_MEDIUM)
        .color(palette.muted)
}

/// One comment of a conversation: who wrote it and when, over its Markdown.
pub fn comment_card(
    key: String,
    login: Option<&str>,
    created_at: Option<i64>,
    body: &str,
    now_ms: i64,
    kit: &Kit,
    palette: &Palette,
) -> El {
    let mut head =
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(author(format!("{key}/author"), login, palette));
    if let Some(at) = created_at {
        head = head.child(
            text(format!("{} ago", age_label(now_ms - at)))
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    let body = if body.trim().is_empty() {
        text("No text.").font(type_::SMALL).color(palette.muted)
    } else {
        markdown(body, kit, palette)
    };
    col()
        .key(key)
        .w_full()
        .gap(6.0)
        .px(12.0)
        .py(10.0)
        .radius(metrics::RADIUS_LG)
        .border(1.0, palette.border)
        .child(head)
        .child(body.min_w(0.0))
}

/// The detail's title, and who opened it when.
fn heading(entry: &IssueEntry, detail: Option<&IssueDetail>, now_ms: i64, palette: &Palette) -> El {
    let author_login = detail
        .map_or(&entry.author, |detail| &detail.author)
        .as_ref()
        .map(|author| author.login.as_str());
    let mut opened = row()
        .key("issues/detail/opened")
        .w_full()
        .gap(6.0)
        .center_y()
        .child(author(
            "issues/detail/author".to_owned(),
            author_login,
            palette,
        ));
    if let Some(at) = detail.and_then(|detail| detail.created_at) {
        opened = opened.child(
            text(format!("opened {} ago", age_label(now_ms - at)))
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    if detail.is_some_and(|detail| !detail.writable) {
        opened = opened.child(text("Read-only").font(type_::SMALL).color(palette.muted));
    }
    col()
        .w_full()
        .gap(8.0)
        .child(
            text(detail.map_or(&entry.title, |detail| &detail.title).clone())
                .key("issues/detail/title")
                .font(type_::TITLE)
                .color(palette.foreground)
                .wrap(),
        )
        .child(opened)
}

/// The `Labels` and `Assignees` lines.
fn people(entry: &IssueEntry, detail: Option<&IssueDetail>, palette: &Palette) -> El {
    let labels_of = detail.map_or(&entry.labels, |detail| &detail.labels);
    let assignees = detail.map_or(&entry.assignees, |detail| &detail.assignees);
    col()
        .w_full()
        .gap(6.0)
        .child(meta_row(
            "issues/detail/labels",
            None,
            "Labels",
            76.0,
            labels_of
                .iter()
                .enumerate()
                .map(|(index, label)| {
                    label_chip(format!("issues/detail/label/{index}"), label, None, palette)
                })
                .collect(),
            palette,
        ))
        .child(meta_row(
            "issues/detail/assignees",
            None,
            "Assignees",
            76.0,
            assignees
                .iter()
                .enumerate()
                .map(|(index, assignee)| {
                    author(
                        format!("issues/detail/assignee/{index}"),
                        Some(&assignee.login),
                        palette,
                    )
                })
                .collect(),
            palette,
        ))
}

/// A collapsible section's heading (`PullRequestSection`): its title, then a chevron that turns
/// as it opens; the caller attaches the press that folds it.
pub fn fold_heading(key: &str, title: &str, open: bool, palette: &Palette) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(title.to_owned())
        .expanded(open)
        .gap(6.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_group()
        .child(
            text(title.to_owned())
                .font(type_::SMALL_MEDIUM)
                .color(palette.muted)
                .group_color(palette.foreground),
        )
        .child(
            glyph(&icons::CHEVRON_RIGHT, 14.0, fade(palette.muted, 0.6))
                .rotate(if open {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.0
                })
                .rotate_motion(timeline::FOLD),
        )
}

/// The collapsible `Description`, its Markdown under a chevron that turns as it opens.
fn description<S: 'static>(
    detail: &IssueDetail,
    open: bool,
    kit: &Kit,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let toggle = fold_heading(
        "issues/detail/description/toggle",
        "Description",
        open,
        palette,
    )
    .on_press(bind.send(IssueAction::ToggleDescription));
    let section = col()
        .key("issues/detail/description")
        .w_full()
        .gap(8.0)
        .child(toggle);
    if !open {
        return section;
    }
    section.child(if detail.body.trim().is_empty() {
        text("No description provided.")
            .font(type_::BODY)
            .color(palette.muted)
    } else {
        markdown(&detail.body, kit, palette).min_w(0.0)
    })
}

/// `Comments (N)` and the conversation's newest page.
fn comments(detail: &IssueDetail, now_ms: i64, kit: &Kit, palette: &Palette) -> El {
    let count = detail
        .comment_count
        .max(u64::try_from(detail.comments.len()).unwrap_or(u64::MAX));
    let mut comments =
        col()
            .key("issues/detail/comments")
            .w_full()
            .gap(8.0)
            .child(section_heading(
                "issues/detail/comments/heading",
                &if count == 0 {
                    "Comments".to_owned()
                } else {
                    format!("Comments ({count})")
                },
                palette,
            ));
    if detail.comments.is_empty() {
        comments = comments.child(
            text("No comments yet.")
                .font(type_::BODY)
                .color(palette.muted),
        );
    } else if detail.comments_cursor.is_some() {
        comments = comments.child(
            text(format!(
                "The latest {} comments; older ones are on {}.",
                detail.comments.len(),
                tracker_name(&detail.tracker)
            ))
            .font(type_::SMALL)
            .color(palette.muted),
        );
    }
    comments.children(detail.comments.iter().map(|comment| {
        comment_card(
            format!("issues/detail/comment/{}", comment.id),
            comment.author.as_ref().map(|author| author.login.as_str()),
            comment.created_at,
            &comment.body,
            now_ms,
            kit,
            palette,
        )
    }))
}

/// The detail's body: title, who opened it when, labels and assignees, the description and the
/// conversation. Until the detail lands the listed row stands in and the rest waits.
fn detail_body<S: 'static>(
    entry: &IssueEntry,
    model: &IssuesPanel,
    now_ms: i64,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    let detail = model.detail.as_ref();
    let mut body = col()
        .key("issues/detail/body")
        .w_full()
        .px(20.0)
        .pt(16.0)
        .pb(24.0)
        .gap(16.0)
        .child(heading(entry, detail, now_ms, palette))
        .child(people(entry, detail, palette));
    let Some(detail) = detail else {
        return body.child(match model.detail_error.as_deref() {
            Some(error) => empty_state(
                "issues/detail/failed",
                &icons::TRIANGLE_ALERT,
                "Could not load this issue",
                error,
                Some(parts::action_button(
                    "issues/detail/retry",
                    "Retry",
                    ButtonLook::Outline,
                    true,
                    bind.send(IssueAction::RefreshDetail),
                    palette,
                )),
                palette,
            ),
            None => ghost_rows("issues/detail/loading", "Loading issue…", palette),
        });
    };
    if let Some(error) = model.detail_error.as_deref() {
        body = body.child(banner(
            "issues/detail/stale",
            Tone::Warning,
            "Could not refresh this issue",
            error,
            palette,
        ));
    }
    if let Some(error) = model.state_error.as_deref() {
        body = body.child(banner(
            "issues/detail/state-failed",
            Tone::Warning,
            "The state could not be changed",
            error,
            palette,
        ));
    }
    let kit = palette.kit();
    body.child(description(
        detail,
        !model.description_folded,
        &kit,
        bind,
        palette,
    ))
    .child(comments(detail, now_ms, &kit, palette))
}

/// What a detail's docked composer edits and posts.
pub struct Dock<'a, M, A> {
    /// The key its parts extend.
    pub key: &'a str,
    /// Why no comment can be left here, when none can.
    pub blocked: Option<&'a str>,
    /// The comment being written.
    pub field: &'a TextEdit,
    /// Where that comment lives in the model.
    pub edit: fn(&mut M) -> &mut TextEdit,
    /// What posts it.
    pub send: A,
    /// Whether it can be posted now.
    pub ready: bool,
    /// Why the last one did not post.
    pub error: Option<&'a str>,
}

/// The composer docked under a detail: `Leave a comment` and its send arrow, or why no comment
/// can be left here.
pub fn comment_dock<S: 'static, M: 'static, A: Clone + 'static>(
    dock: Dock<'_, M, A>,
    bind: Bind<S, M, A>,
    palette: &Palette,
) -> El {
    let key = dock.key;
    let frame = col()
        .key(format!("{key}/composer"))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(6.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border);
    if let Some(blocked) = dock.blocked {
        return frame.child(
            text(blocked.to_owned())
                .key(format!("{key}/composer/blocked"))
                .font(type_::SMALL)
                .color(palette.muted),
        );
    }
    let kit = palette.kit();
    let (edit, submit) = (dock.edit, dock.send.clone());
    let field = TextArea::new(dock.field)
        .placeholder("Leave a comment")
        .label("Leave a comment")
        .plain()
        .width(None)
        .auto_grow(1, 6)
        .on_edit(move |state: &mut S| edit((bind.model)(state)))
        .on_submit(move |state: &mut S, _: &mut Tx| {
            (bind.dispatch)(state, submit.clone());
        })
        .build(&kit);
    let ready = dock.ready;
    let send = el()
        .key(format!("{key}/composer/send"))
        .role("button")
        .label("Comment")
        .help("Comment".to_owned())
        .size(28.0, 28.0)
        .radius(14.0)
        .center()
        .fill(if ready {
            palette.primary
        } else {
            fade(palette.muted, 0.25)
        })
        .child(glyph(
            &icons::ARROW_UP,
            16.0,
            if ready {
                palette.primary_foreground
            } else {
                palette.muted
            },
        ));
    let card = row()
        .key(format!("{key}/composer/card"))
        .w_full()
        .pl(12.0)
        .pr(6.0)
        .py(6.0)
        .gap(8.0)
        .items_end()
        .radius(14.0)
        .fill(palette.card)
        .border(1.0, palette.border)
        .child(el().grow(1.0).min_w(0.0).py(4.0).child(field))
        .child(parts::when_enabled(send, ready, bind.send(dock.send)));
    frame.child(card).children(dock.error.map(|error| {
        text(error.to_owned())
            .key(format!("{key}/composer/error"))
            .font(type_::SMALL)
            .color(palette.destructive)
            .wrap()
    }))
}

/// The open issue: its strip, the scrolling detail, and the composer docked under it.
fn detail_pane<S: 'static>(
    entry: &IssueEntry,
    model: &IssuesPanel,
    cx: Context<'_>,
    bind: Bind<S, IssuesPanel, IssueAction>,
    palette: &Palette,
) -> El {
    col()
        .key("issues/detail")
        .role("region")
        .label(format!("Issue {}", entry.display_key))
        .grow(1.0)
        .min_w(320.0)
        .h_full()
        .child(strip(entry, model, cx, bind, palette))
        .child(
            col()
                .key("issues/detail/scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(16.0)
                .child(detail_body(entry, model, cx.now_ms, bind, palette)),
        )
        .children(model.detail.as_ref().map(|detail| {
            comment_dock(
                Dock {
                    key: "issues/detail",
                    blocked: (!detail.can_comment())
                        .then_some("You cannot comment on this issue from here."),
                    field: &model.comment,
                    edit: comment_field,
                    send: IssueAction::Comment,
                    ready: model.can_send_comment(),
                    error: model.comment_error.as_deref(),
                },
                bind,
                palette,
            )
        }))
}

/// Reads the listing for the view's state, and the open issue again.
pub fn load(app: &mut App) {
    load_list(app);
    load_detail(app, false);
}

/// Reads the open issue; `refresh` asks its tracker rather than a recent shared read.
fn load_detail(app: &mut App, refresh: bool) {
    let wake = super::workspace::utility_wake(app);
    if let Some(request) = app.issues.detail_request(refresh, wake) {
        app.send(UiCommand::Utility(request));
    }
}

/// Takes what landed: the listing, the open issue, and a posted comment, after which the issue
/// is read again so the comment shows; whether anything did.
pub fn take_answers(app: &mut App) -> bool {
    let list = app.issues.take_answer();
    let detail = app.issues.take_detail();
    let comment = app.issues.take_comment();
    if comment == Some(true) {
        load_detail(app, true);
    }
    // A moved issue may leave the listed state, so the list is read again with it.
    let moved = app.issues.take_state();
    if moved == Some(true) {
        load_list(app);
        load_detail(app, true);
    }
    list || detail || comment.is_some() || moved.is_some()
}

fn load_list(app: &mut App) {
    let wake = super::workspace::utility_wake(app);
    let request = app.issues.request(wake);
    app.send(UiCommand::Utility(request));
}

/// Starts a thread in `project_id` drafted with `prompt`, leaving the view once it opened.
pub fn start_thread(app: &mut App, project_id: &str, prompt: &str) {
    // Without a ready provider no thread starts; the notice says so and the list stays.
    let before = app.ui.selected_thread.clone();
    app.new_thread_in(project_id);
    if app.ui.selected_thread != before {
        app.close_panel();
        app.draft = TextEdit::new(prompt);
    }
}

/// Where the view's actions go.
pub fn dispatch(app: &mut App, action: IssueAction) {
    if !app.issues.reduce(&action) {
        return;
    }
    match action {
        IssueAction::Filter(_)
        | IssueAction::Sort(_)
        | IssueAction::ToggleProject(_)
        | IssueAction::ShowAllProjects
        | IssueAction::Refresh => load_list(app),
        IssueAction::SetState(state) => {
            let wake = super::workspace::utility_wake(app);
            if let Some(request) = app.issues.set_state_request(&state, wake) {
                app.send(UiCommand::Utility(request));
            }
        }
        IssueAction::Select(_) => load_detail(app, false),
        IssueAction::RefreshDetail => load_detail(app, true),
        IssueAction::Comment => {
            let wake = super::workspace::utility_wake(app);
            if let Some(request) = app.issues.comment_request(wake) {
                app.send(UiCommand::Utility(request));
            }
        }
        IssueAction::OpenThread(thread_id) => {
            app.close_panel();
            app.select_thread(&thread_id);
        }
        IssueAction::StartThread { project_id, prompt } => {
            start_thread(app, &project_id, &prompt);
        }
        IssueAction::ClearSearch
        | IssueAction::CloseDetail
        | IssueAction::ToggleDescription
        | IssueAction::ToggleMenu(_)
        | IssueAction::CloseMenu => {}
    }
}
