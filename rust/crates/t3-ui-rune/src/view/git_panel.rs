//! The git panel: the checkout's branch and upstream, the branches to switch to, the working tree
//! split into staged and unstaged changes, a commit composer and the branch's pull request.

use std::collections::BTreeSet;

use rune::{Color, Cursor, El, Icon, ScrollSpec, TextEdit, col, el, oklch, row, text};

use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{
    self, Badge, Bind, GIT_COMMIT, GIT_PULL_REQUEST, Tone, action_button, badge, banner, dot_badge,
    empty_state, fade, glyph_button, group, line_counts,
};
use crate::view::{ButtonLook, button_chrome, glyph};
use crate::{icons, motion};

/// A changed path's state in the index or the working tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    /// Changed content.
    Modified,
    /// A new, tracked path.
    Added,
    /// A removed path.
    Deleted,
    /// Moved from another path.
    Renamed,
    /// Not tracked yet.
    Untracked,
}

impl FileStatus {
    /// `git status --short`'s letter.
    #[must_use]
    pub fn letter(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "U",
        }
    }

    /// The words a screen reader hears.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Modified => "Modified",
            Self::Added => "Added",
            Self::Deleted => "Deleted",
            Self::Renamed => "Renamed",
            Self::Untracked => "Untracked",
        }
    }
}

/// One changed path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitFile {
    /// The repository-relative path.
    pub path: String,
    /// What changed.
    pub status: FileStatus,
    /// Lines added.
    pub additions: u32,
    /// Lines removed.
    pub deletions: u32,
}

/// A branch to switch to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    /// `main`, or `origin/main` for a remote-tracking branch.
    pub name: String,
    /// Whether this is a remote-tracking branch.
    pub remote: bool,
}

/// A pull request's checks, summed up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checks {
    /// Some are still running.
    Pending,
    /// All passed.
    Passing,
    /// At least one failed.
    Failing,
}

/// Whether a pull request can merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mergeable {
    /// It merges cleanly.
    Clean,
    /// It conflicts with its base.
    Conflicts,
    /// Reviews or rules hold it back.
    Blocked,
}

/// Where a pull request stands (`PULL_REQUEST_STATE_PRESENTATION`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PullRequestState {
    /// Open for review.
    #[default]
    Open,
    /// Open as a draft.
    Draft,
    /// Merged into its base.
    Merged,
    /// Closed without merging.
    Closed,
}

impl PullRequestState {
    /// The badge's word.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Draft => "Draft",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
        }
    }

    /// Its tone: Tailwind's `-600` on light, `-300` at 90% (`zinc-400` at 80%) on dark.
    #[must_use]
    pub fn ink(self, palette: &Palette) -> Color {
        let (light, dark, alpha) = match self {
            Self::Open => (
                oklch(0.596, 0.145, 163.225),
                oklch(0.845, 0.143, 164.978),
                0.9,
            ),
            Self::Draft => (
                oklch(0.552, 0.016, 285.938),
                oklch(0.705, 0.015, 286.067),
                0.8,
            ),
            Self::Merged => (
                oklch(0.541, 0.281, 293.009),
                oklch(0.811, 0.111, 293.571),
                0.9,
            ),
            Self::Closed => (
                oklch(0.577, 0.245, 27.325),
                oklch(0.808, 0.114, 19.571),
                0.9,
            ),
        };
        if palette.dark {
            dark.alpha(alpha)
        } else {
            light
        }
    }
}

/// The pull request open for the current branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    /// Its number on the forge.
    pub number: u32,
    /// Its title.
    pub title: String,
    /// Open, draft, merged or closed.
    pub state: PullRequestState,
    /// Its checks.
    pub checks: Checks,
    /// Checks that passed.
    pub passed: u32,
    /// All checks.
    pub total: u32,
    /// Whether it can merge.
    pub mergeable: Mergeable,
}

/// A repository's state, as the server reported it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Repo {
    /// The checked-out branch (`None` when detached).
    pub branch: Option<String>,
    /// The upstream it tracks.
    pub upstream: Option<String>,
    /// Commits the upstream lacks.
    pub ahead: u32,
    /// Commits the branch lacks.
    pub behind: u32,
    /// Local and remote-tracking branches.
    pub branches: Vec<Branch>,
    /// Changes in the index.
    pub staged: Vec<GitFile>,
    /// Changes in the working tree, untracked paths included.
    pub unstaged: Vec<GitFile>,
    /// The branch's open pull request.
    pub pull_request: Option<PullRequest>,
}

impl Repo {
    /// Whether nothing is staged or changed.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty()
    }
}

/// A remote operation in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteOp {
    /// `git fetch`.
    Fetch,
    /// `git pull`.
    Pull,
    /// `git push`.
    Push,
}

/// The panel's model.
#[derive(Debug, Clone, Default)]
pub struct GitPanel {
    /// The repository, or `None` when the folder is not one.
    pub repo: Option<Repo>,
    /// The last operation's failure.
    pub error: Option<String>,
    /// The branch filter.
    pub branch_filter: TextEdit,
    /// The commit subject draft.
    pub subject: TextEdit,
    /// The remote operation running now.
    pub busy: Option<RemoteOp>,
    /// The server reads status, switches branches and pulls, but serves no staging, commit or
    /// push: those controls are left out rather than shown failing.
    pub read_only: bool,
    /// The sections folded shut ([`STAGED`], [`CHANGES`], [`PULL_REQUEST`]).
    pub collapsed: BTreeSet<String>,
}

/// The `Staged changes` section's key.
pub const STAGED: &str = "git/staged";
/// The `Changes` section's key.
pub const CHANGES: &str = "git/unstaged";
/// The `Pull request` section's key.
pub const PULL_REQUEST: &str = "git/pr-section";

/// What the panel asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitAction {
    /// Run a remote operation.
    Remote(RemoteOp),
    /// Check out this branch.
    Checkout(String),
    /// Stage this path.
    Stage(String),
    /// Unstage this path.
    Unstage(String),
    /// Stage every change.
    StageAll,
    /// Commit the index with this subject.
    Commit(String),
    /// Open the pull request with this number.
    OpenPullRequest(u32),
    /// Make the folder a repository.
    Init,
    /// Hide the error banner.
    DismissError,
}

impl GitPanel {
    /// Branches matching the filter, local ones first, the checked-out one excluded from neither.
    #[must_use]
    pub fn filtered_branches(&self) -> Vec<&Branch> {
        let Some(repo) = &self.repo else {
            return Vec::new();
        };
        let needle = parts::query(&self.branch_filter);
        let mut branches: Vec<&Branch> = repo
            .branches
            .iter()
            .filter(|branch| parts::matches(&needle, &[&branch.name]))
            .collect();
        branches.sort_by_key(|branch| branch.remote);
        branches
    }

    /// Whether the composer may commit: a subject, something staged, nothing in flight.
    #[must_use]
    pub fn can_commit(&self) -> bool {
        self.busy.is_none()
            && !self.subject.text.trim().is_empty()
            && self
                .repo
                .as_ref()
                .is_some_and(|repo| !repo.staged.is_empty())
    }

    /// Whether the section keyed `section` shows its rows.
    #[must_use]
    pub fn is_open(&self, section: &str) -> bool {
        !self.collapsed.contains(section)
    }

    /// Folds the section keyed `section` open or shut.
    pub fn toggle(&mut self, section: &str) {
        if !self.collapsed.remove(section) {
            self.collapsed.insert(section.to_owned());
        }
    }

    /// Applies what the panel handles itself; returns whether the host has work to do.
    pub fn reduce(&mut self, action: &GitAction) -> bool {
        match action {
            GitAction::DismissError => {
                self.error = None;
                false
            }
            GitAction::Remote(op) => {
                self.busy = Some(*op);
                true
            }
            _ => true,
        }
    }
}

/// A status letter: the monospace scale at semibold.
const STATUS_LETTER: rune::tok::TextStyle = rune::tok::TextStyle::new(12.0, 600.0).lh(18.0).mono();

fn status_ink(status: FileStatus, palette: &Palette) -> rune::Color {
    match status {
        FileStatus::Modified | FileStatus::Renamed => palette.warning,
        FileStatus::Added => palette.addition,
        FileStatus::Deleted => palette.deletion,
        FileStatus::Untracked => palette.muted,
    }
}

fn file_row<S: 'static>(
    file: &GitFile,
    staged: bool,
    read_only: bool,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let (name, folder) = match file.path.rsplit_once('/') {
        Some((folder, name)) => (name.to_owned(), format!("{folder}/")),
        None => (file.path.clone(), String::new()),
    };
    let side = if staged { "staged" } else { "unstaged" };
    let (verb, quick_icon, action) = if staged {
        (
            "Unstage",
            &icons::MINUS,
            GitAction::Unstage(file.path.clone()),
        )
    } else {
        ("Stage", &icons::PLUS, GitAction::Stage(file.path.clone()))
    };
    let ink = status_ink(file.status, palette);
    row()
        .key(format!("git/{side}/{}", file.path))
        .label(format!("{} {}", file.status.label(), file.path))
        .w_full()
        .h(36.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .hover_group()
        .hover_fill(palette.row_hover)
        .child(
            row()
                .w(12.0)
                .center()
                .child(text(file.status.letter()).font(STATUS_LETTER).color(ink)),
        )
        .child(
            row()
                .grow(1.0)
                .min_w(0.0)
                .clip_rounded(0.0)
                .child(
                    text(name)
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground)
                        .truncate()
                        .min_w(0.0),
                )
                .child(
                    text(folder)
                        .font(type_::SMALL)
                        .color(palette.secondary)
                        .ml(6.0)
                        .truncate_head()
                        .shrink(),
                ),
        )
        .child(line_counts(file.additions, file.deletions, palette))
        .children(
            (!read_only).then(|| quick_action(file, side, verb, quick_icon, action, bind, palette)),
        )
}

/// A file row's stage or unstage glyph: hidden until the row is hovered or focused (the web's
/// `opacity-0 group-hover:opacity-100` row actions), fading on the 150 ms ease.
fn quick_action<S: 'static>(
    file: &GitFile,
    side: &str,
    verb: &str,
    quick_icon: &'static Icon,
    action: GitAction,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let control = el()
        .key(format!("git/{side}/{}/toggle", file.path))
        .role("button")
        .label(format!("{verb} {}", file.path))
        .help(verb.to_owned())
        .size(24.0, 24.0)
        .radius(6.0)
        .center()
        .child(glyph(quick_icon, 14.0, palette.icon_muted).group_color(palette.foreground));
    button_chrome(control, ButtonLook::Ghost, palette)
        .group_opacity(0.0, 1.0)
        .group_motion(motion::TRANSITION, motion::TRANSITION)
        .cursor(Cursor::Pointer)
        .on_press(bind.send(action))
}

/// A section heading that folds its rows (`CollapsibleSectionHeader`): the chevron turning a
/// quarter as it opens, the title and its count, and `trailing` beside it outside the toggle.
#[allow(clippy::too_many_arguments)] // One heading and how it folds.
fn fold_heading<S: 'static>(
    section: &'static str,
    title: El,
    words: &str,
    count: Option<El>,
    trailing: Option<El>,
    open: bool,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let chevron = motion::turn(
        glyph(&icons::CHEVRON_RIGHT, 14.0, palette.icon_muted).group_color(palette.foreground),
        open,
    );
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            row()
                .key(format!("{section}/toggle"))
                .role("button")
                .label(words.to_owned())
                .expanded(open)
                .grow(1.0)
                .min_w(0.0)
                .min_h(28.0)
                .px(4.0)
                .gap(6.0)
                .center_y()
                .radius(6.0)
                .hover_group()
                .hover_fill(palette.row_hover)
                .cursor(Cursor::Pointer)
                .on_press(move |state: &mut S| (bind.model)(state).toggle(section))
                .child(el().size(16.0, 16.0).center().child(chevron))
                .child(title.truncate().min_w(0.0).shrink())
                .children(count),
        )
        .children(trailing)
}

#[allow(clippy::too_many_arguments)] // One section of the working tree and how it reads.
fn changes<S: 'static>(
    model: &GitPanel,
    key: &'static str,
    title: &str,
    files: &[GitFile],
    staged: bool,
    trailing: Option<El>,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let read_only = model.read_only;
    let open = model.is_open(key);
    let count = badge(
        None,
        &files.len().to_string(),
        Badge::Tint(palette.muted),
        palette,
    );
    let mut rows = Vec::new();
    if files.is_empty() {
        rows.push(
            text(if staged {
                "Nothing staged. Stage changes below to commit them."
            } else if read_only {
                "The working tree is clean."
            } else {
                "No unstaged changes."
            })
            .font(type_::SMALL)
            .color(palette.muted)
            .px(12.0)
            .py(10.0),
        );
    }
    for file in files {
        rows.push(file_row(file, staged, read_only, bind, palette));
    }
    let heading = fold_heading(
        key,
        text(title.to_owned())
            .font(type_::TITLE)
            .color(palette.foreground),
        &format!("{title} ({})", files.len()),
        Some(count),
        trailing,
        open,
        bind,
        palette,
    );
    col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .child(col().w_full().px(12.0).child(heading))
        .children(open.then(|| motion::fold(group(format!("{key}/files"), rows, palette))))
}

fn composer<S: 'static>(
    model: &GitPanel,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let staged = model.repo.as_ref().map_or(0, |repo| repo.staged.len());
    let input = bind
        .field(
            &model.subject,
            |model| &mut model.subject,
            "Commit subject",
            "Commit subject",
        )
        .leading_icon(&GIT_COMMIT)
        .build(&palette.kit());
    group("git/composer".to_owned(), Vec::new(), palette)
        .padding(12.0)
        .gap(10.0)
        .child(row().key("git/subject").w_full().child(input))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(match staged {
                        0 => "Stage a change to commit.".to_owned(),
                        1 => "1 file staged".to_owned(),
                        count => format!("{count} files staged"),
                    })
                    .font(type_::SMALL)
                    .color(palette.muted)
                    .grow(1.0),
                )
                .child(action_button(
                    "git/commit",
                    "Commit",
                    ButtonLook::Primary,
                    model.can_commit(),
                    bind.send(GitAction::Commit(model.subject.text.trim().to_owned())),
                    palette,
                )),
        )
}

fn pull_request<S: 'static>(
    pr: &PullRequest,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let (checks, checks_ink) = match pr.checks {
        Checks::Pending => (format!("Checks {}/{}", pr.passed, pr.total), palette.info),
        Checks::Passing => (
            format!("Checks {}/{}", pr.passed, pr.total),
            palette.success,
        ),
        Checks::Failing => {
            let failing = pr.total.saturating_sub(pr.passed);
            (
                if failing == 0 {
                    "Failing".to_owned()
                } else {
                    format!("{failing} failing")
                },
                palette.error,
            )
        }
    };
    let (merge, merge_ink) = match pr.mergeable {
        Mergeable::Clean => ("Mergeable", palette.success),
        Mergeable::Conflicts => ("Conflicts", palette.error),
        Mergeable::Blocked => ("Blocked", palette.warning),
    };
    let state_ink = pr.state.ink(palette);
    let open = matches!(pr.state, PullRequestState::Open | PullRequestState::Draft);
    group("git/pr".to_owned(), Vec::new(), palette)
        .role("button")
        .label(format!(
            "Pull request #{} ({})",
            pr.number,
            pr.state.label()
        ))
        .padding(12.0)
        .gap(8.0)
        .hover_fill(fade(palette.accent, 0.8))
        .cursor(Cursor::Pointer)
        .on_press(bind.send(GitAction::OpenPullRequest(pr.number)))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(glyph(&GIT_PULL_REQUEST, 14.0, state_ink))
                .child(
                    text(format!("#{}", pr.number))
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.muted),
                )
                .child(
                    text(pr.title.clone())
                        .font(type_::SMALL_MEDIUM)
                        .color(palette.foreground)
                        .truncate()
                        .grow(1.0)
                        .shrink(),
                ),
        )
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gaps(6.0, 6.0)
                .center_y()
                .child(badge(
                    Some("git/pr/state".to_owned()),
                    pr.state.label(),
                    Badge::Tint(state_ink),
                    palette,
                ))
                .children(open.then(|| {
                    dot_badge(
                        Some("git/pr/checks".to_owned()),
                        &checks,
                        checks_ink,
                        palette,
                    )
                }))
                .children(open.then(|| {
                    badge(
                        Some("git/pr/mergeable".to_owned()),
                        merge,
                        Badge::Tint(merge_ink),
                        palette,
                    )
                })),
        )
}

fn branches<S: 'static>(
    model: &GitPanel,
    repo: &Repo,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let filter = bind
        .field(
            &model.branch_filter,
            |model| &mut model.branch_filter,
            "Filter branches",
            "Filter branches",
        )
        .leading_icon(&icons::SEARCH)
        .build(&palette.kit());
    let shown = model.filtered_branches();
    let mut list = col().key("git/branches").w_full().gap(1.0);
    if shown.is_empty() {
        list = list.child(
            text("No branch matches the filter.")
                .font(type_::SMALL)
                .color(palette.muted)
                .px(8.0)
                .py(6.0),
        );
    }
    for branch in shown {
        let current = repo.branch.as_deref() == Some(branch.name.as_str());
        let mut item = row()
            .key(format!("git/branch/{}", branch.name))
            .role("radio")
            .checked(current)
            .label(branch.name.clone())
            .w_full()
            .h(30.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(7.0)
            .child(glyph(
                if branch.remote {
                    &parts::GLOBE
                } else {
                    &icons::GIT_BRANCH
                },
                13.0,
                palette.muted,
            ))
            .child(
                text(branch.name.clone())
                    .font(if current {
                        type_::SMALL_MEDIUM
                    } else {
                        type_::SMALL
                    })
                    .color(palette.foreground)
                    .truncate()
                    .grow(1.0)
                    .shrink(),
            );
        item = if current {
            item.fill(palette.accent)
                .child(glyph(&icons::CHECK, 14.0, palette.primary))
        } else {
            item.hover_fill(palette.row_hover)
                .cursor(Cursor::Pointer)
                .on_press(bind.send(GitAction::Checkout(branch.name.clone())))
        };
        list = list.child(item);
    }
    let mut side = col()
        .key("git/side")
        .w_frac(0.4)
        .max_w(300.0)
        .h_full()
        .px(16.0)
        .py(16.0)
        .gap(10.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.border)
        .child(parts::section(
            "Branches",
            Some(repo.branches.len()),
            palette,
        ))
        .child(row().key("git/branch-filter").w_full().child(filter))
        .child(
            col()
                .key("git/branches-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list),
        );
    if let Some(pr) = &repo.pull_request {
        side = side.children(pull_request_section(model, pr, bind, palette));
    }
    side
}

/// The side column's `Pull request` heading, folding the branch's pull request under it.
fn pull_request_section<S: 'static>(
    model: &GitPanel,
    pr: &PullRequest,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> Vec<El> {
    let open = model.is_open(PULL_REQUEST);
    let heading = fold_heading(
        PULL_REQUEST,
        text("Pull request")
            .font(type_::LABEL)
            .color(palette.muted)
            .group_color(palette.foreground),
        "Pull request",
        None,
        None,
        open,
        bind,
        palette,
    );
    let mut section = vec![heading];
    if open {
        section.push(motion::fold(pull_request(pr, bind, palette)));
    }
    section
}

fn summary(repo: &Repo, palette: &Palette) -> Vec<El> {
    let outline = if palette.dark {
        fade(palette.input, 0.32)
    } else {
        palette.background
    };
    let branch = repo.branch.clone().unwrap_or_else(|| "detached".to_owned());
    let mut badges = vec![
        row()
            .key("git/branch")
            .label(branch.clone())
            .h(28.0)
            .max_w(220.0)
            .min_w(0.0)
            .shrink()
            .px(10.0)
            .gap(6.0)
            .center_y()
            .radius(metrics::RADIUS_MD)
            .fill(outline)
            .border(1.0, palette.input)
            .child(glyph(&icons::GIT_BRANCH, 13.0, palette.muted))
            .child(
                text(branch)
                    .font(type_::MONO_SMALL)
                    .color(palette.foreground)
                    .truncate()
                    .min_w(0.0),
            ),
    ];
    if repo.upstream.is_some() {
        badges.push(
            row()
                .key("git/upstream")
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("↑{}", repo.ahead))
                        .font(type_::MONO_SMALL)
                        .color(if repo.ahead > 0 {
                            palette.foreground
                        } else {
                            palette.secondary
                        }),
                )
                .child(
                    text(format!("↓{}", repo.behind))
                        .font(type_::MONO_SMALL)
                        .color(if repo.behind > 0 {
                            palette.warning
                        } else {
                            palette.secondary
                        }),
                ),
        );
    }
    badges.push(if repo.is_clean() {
        dot_badge(
            Some("git/state".to_owned()),
            "Clean",
            palette.success,
            palette,
        )
    } else {
        dot_badge(
            Some("git/state".to_owned()),
            &format!("{} changed", repo.staged.len() + repo.unstaged.len()),
            palette.warning,
            palette,
        )
    });
    badges
}

fn remote_buttons<S: 'static>(
    model: &GitPanel,
    narrow: bool,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> Vec<El> {
    [
        (RemoteOp::Fetch, "Fetch", &icons::REFRESH),
        (RemoteOp::Pull, "Pull", &parts::ARROW_DOWN),
        (RemoteOp::Push, "Push", &icons::ARROW_UP),
    ]
    .into_iter()
    .filter(|(op, _, _)| !(model.read_only && *op == RemoteOp::Push))
    .map(|(op, label, glyph_icon)| {
        let key = format!("git/{}", label.to_lowercase());
        let control = if narrow {
            crate::view::icon_button(&key, label, glyph_icon, palette)
        } else {
            glyph_button(&key, label, glyph_icon, palette)
        };
        match model.busy {
            Some(running) if running == op => control.busy(true).disabled(true).opacity(0.6),
            Some(_) => control.disabled(true).opacity(0.5),
            None => control.on_press(bind.send(GitAction::Remote(op))),
        }
    })
    .collect()
}

/// Below this width the header drops the upstream subtitle and the remote buttons' words.
pub const NARROW: f32 = 768.0;

/// The panel, filling its parent, `width` points wide.
pub fn render<S: 'static>(
    model: &GitPanel,
    palette: &Palette,
    width: f32,
    bind: Bind<S, GitPanel, GitAction>,
) -> El {
    let panel = col()
        .key("git")
        .role("region")
        .label("Source control")
        .w_full()
        .h_full()
        .fill(palette.background);
    let Some(repo) = &model.repo else {
        return not_a_repository(panel, model, bind, palette);
    };
    let narrow = width < NARROW;
    let mut trailing = summary(repo, palette);
    trailing.push(row().w(8.0).h(1.0));
    trailing.extend(remote_buttons(model, narrow, bind, palette));
    let upstream = repo.upstream.as_deref().unwrap_or("No upstream");
    panel
        .child(parts::header(
            "git/header",
            &icons::GIT_BRANCH,
            "Source control",
            if narrow { "" } else { upstream },
            trailing,
            palette,
        ))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(branches(model, repo, bind, palette))
                .child(
                    col()
                        .key("git/scroll")
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .scroll(ScrollSpec::default())
                        .child(working_tree(model, repo, bind, palette)),
                ),
        )
}

fn not_a_repository<S: 'static>(
    mut panel: El,
    model: &GitPanel,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    panel = panel.child(parts::header(
        "git/header",
        &icons::GIT_BRANCH,
        "Source control",
        "",
        Vec::new(),
        palette,
    ));
    if let Some(error) = &model.error {
        panel = panel.child(col().w_full().px(20.0).pt(16.0).child(error_banner(
            "Git could not read this folder",
            error,
            bind,
            palette,
        )));
    }
    panel.child(empty_state(
        "git/empty",
        &icons::GIT_BRANCH,
        "Not a git repository",
        "Initialize one to track changes, switch branches and commit from here.",
        Some(parts::action_button(
            "git/init",
            "Initialize repository",
            ButtonLook::Primary,
            true,
            bind.send(GitAction::Init),
            palette,
        )),
        palette,
    ))
}

fn error_banner<S: 'static>(
    title: &str,
    error: &str,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    row()
        .w_full()
        .gap(8.0)
        .child(
            banner("git/error", Tone::Error, title, error, palette)
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            crate::view::icon_button("git/error/dismiss", "Dismiss", &icons::X, palette)
                .on_press(bind.send(GitAction::DismissError)),
        )
}

fn working_tree<S: 'static>(
    model: &GitPanel,
    repo: &Repo,
    bind: Bind<S, GitPanel, GitAction>,
    palette: &Palette,
) -> El {
    let mut main = col().key("git/main").w_full().px(20.0).py(16.0).gap(16.0);
    if let Some(error) = &model.error {
        main = main.child(error_banner(
            "The last git command failed",
            error,
            bind,
            palette,
        ));
    }
    if model.read_only {
        main = main.child(banner(
            "git/read-only",
            Tone::Info,
            "Commit and push from the terminal",
            "This server reads changes, switches branches and pulls; staging, commits and pushes \
run in the terminal drawer (Ctrl J).",
            palette,
        ));
        return main.child(changes(
            model,
            CHANGES,
            "Changes",
            &repo.unstaged,
            false,
            None,
            bind,
            palette,
        ));
    }
    main = main.child(composer(model, bind, palette));
    main = main.child(changes(
        model,
        STAGED,
        "Staged changes",
        &repo.staged,
        true,
        None,
        bind,
        palette,
    ));
    let stage_all = (!repo.unstaged.is_empty()).then(|| {
        parts::action_button(
            "git/stage-all",
            "Stage all",
            ButtonLook::Ghost,
            true,
            bind.send(GitAction::StageAll),
            palette,
        )
    });
    main.child(changes(
        model,
        CHANGES,
        "Changes",
        &repo.unstaged,
        false,
        stage_all,
        bind,
        palette,
    ))
}
