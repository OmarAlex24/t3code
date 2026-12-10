//! The Files surface (`FilePreviewPanel` over `FileBrowserPanel`): the checkout's explorer with
//! its refresh, `Search files` filter and expand-all, folders listed as they open
//! (`projects.listEntries`), and a picked file read (`projects.readFile`) into a highlighted,
//! line-numbered viewer beside the explorer, under its breadcrumb bar.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use rune::tok::TextStyle;
use rune::{Cursor, El, GrowthSpec, ScrollSpec, Span, TextEdit, Tx, col, el, row, text};
use rune_kit::TextInput;
use t3_client_runtime::client::{ProjectEntries, ProjectEntryKind};
use t3_client_runtime::project_files::{FilePreview, FileTree, TreeRow, name_of};
use t3_client_runtime::utility_rpc::{Feed, Fetched, UtilityRequest};

use crate::app::{App, Surface, UiCommand};
use crate::icons;
use crate::theme::{Palette, metrics, type_};
use crate::view::glyph;
use crate::view::parts::empty_state;
use crate::view::syntax::{Lang, line_spans};
use crate::view::workspace::{pointer, utility_wake};

/// `FileExplorerPane`'s default width beside a shown file.
pub const EXPLORER_WIDTH: f32 = 256.0;
/// The subheaders' height (`h-10`).
const SUBHEADER: f32 = 40.0;
/// One tree row.
const TREE_ROW: f32 = 24.0;
/// How far each folder level indents.
const INDENT: f32 = 12.0;
/// One line of code (`--diffs-line-height`).
const CODE_LINE: f32 = 20.0;
/// The tree's and the breadcrumbs' type (`--trees-font-size-override: 0.75rem`, `text-xs`).
const SMALL: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
/// The code's type.
const CODE: TextStyle = type_::MONO;
/// Why a read failed on a server without the method.
const UNSUPPORTED: &str = "Update this environment's T3 Code server to browse files.";

/// A file's code colours, line by line.
pub type LineSpans = Arc<Vec<Vec<Span>>>;

/// One thread's Files surface: the checkout it lists, the tree, the filter and the shown file.
#[derive(Clone)]
pub struct FilesSurface {
    /// The checkout listed; another one starts the surface over.
    pub cwd: Option<String>,
    /// The listed folders and the open ones.
    pub tree: FileTree,
    /// The file shown beside the explorer.
    pub selected: Option<String>,
    /// `Search files`.
    pub filter: TextEdit,
    /// Whether the explorer shows beside a file (`t3code.fileExplorerOpen`, open by default).
    pub explorer_open: bool,
    /// The folders being listed.
    pub loading: BTreeSet<String>,
    /// Why a folder's listing failed.
    pub errors: BTreeMap<String, String>,
    /// The filter's last answer, with the query it answered.
    pub matches: Option<(String, Fetched<ProjectEntries>)>,
    /// The shown file's read; `None` while it loads.
    pub file: Option<Fetched<FilePreview>>,
    listings: HashMap<String, Feed<ProjectEntries>>,
    search: Feed<ProjectEntries>,
    file_feed: Feed<FilePreview>,
    /// The shown file's lines.
    lines: Arc<Vec<String>>,
    /// Their colours in the appearance they were last drawn in.
    spans: RefCell<Option<(bool, LineSpans)>>,
}

impl Default for FilesSurface {
    fn default() -> Self {
        Self {
            cwd: None,
            tree: FileTree::default(),
            selected: None,
            filter: TextEdit::default(),
            explorer_open: true,
            loading: BTreeSet::new(),
            errors: BTreeMap::new(),
            matches: None,
            file: None,
            listings: HashMap::new(),
            search: Feed::default(),
            file_feed: Feed::default(),
            lines: Arc::default(),
            spans: RefCell::default(),
        }
    }
}

impl FilesSurface {
    /// The shown file's lines.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// The query the filter holds, trimmed.
    #[must_use]
    pub fn query(&self) -> &str {
        self.filter.text.trim()
    }

    /// The rows on screen: the filter's matches while it holds a query, else the tree.
    #[must_use]
    pub fn rows(&self) -> Vec<TreeRow> {
        match &self.matches {
            Some((query, Fetched::Ready(found)))
                if !self.query().is_empty() && query == self.query() =>
            {
                FileTree::of_matches(&found.entries).rows()
            }
            _ if !self.query().is_empty() => Vec::new(),
            _ => self.tree.rows(),
        }
    }

    /// The shown file's code colours for `dark`, highlighted once per file and appearance.
    pub fn spans(&self, dark: bool) -> Arc<Vec<Vec<Span>>> {
        if let Some((held, spans)) = &*self.spans.borrow()
            && *held == dark
        {
            return Arc::clone(spans);
        }
        let lines: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        let spans = Arc::new(
            self.selected
                .as_deref()
                .and_then(Lang::for_path)
                .map_or_else(
                    || vec![Vec::new(); lines.len()],
                    |lang| line_spans(lang, &lines, dark),
                ),
        );
        self.spans.replace(Some((dark, Arc::clone(&spans))));
        spans
    }

    /// Lands what was read; whether anything did.
    pub fn take_answers(&mut self) -> bool {
        let mut landed = false;
        for (folder, feed) in &self.listings {
            let Some(answer) = feed.take() else {
                continue;
            };
            landed = true;
            self.loading.remove(folder);
            match answer {
                Fetched::Ready(found) => {
                    self.errors.remove(folder);
                    self.tree.set_listing(folder, &found.entries);
                }
                Fetched::Unsupported => {
                    self.errors.insert(folder.clone(), UNSUPPORTED.to_owned());
                }
                Fetched::Failed(reason) => {
                    self.errors.insert(folder.clone(), reason);
                }
            }
        }
        if let Some(answer) = self.search.take() {
            landed = true;
            self.matches = Some((self.query().to_owned(), answer));
        }
        if let Some(answer) = self.file_feed.take() {
            landed = true;
            self.lines = Arc::new(match &answer {
                Fetched::Ready(FilePreview::Text(file)) => {
                    file.contents.lines().map(str::to_owned).collect()
                }
                _ => Vec::new(),
            });
            self.spans.replace(None);
            self.file = Some(answer);
        }
        landed
    }
}

fn ask_listing(app: &mut App, folder: &str) {
    let wake = utility_wake(app);
    let files = &mut app.right_panel.files;
    let Some(cwd) = files.cwd.clone() else {
        return;
    };
    files.loading.insert(folder.to_owned());
    let ticket = files
        .listings
        .entry(folder.to_owned())
        .or_default()
        .ask(wake);
    app.send(UiCommand::Utility(UtilityRequest::ProjectEntries {
        cwd,
        directory_path: folder.to_owned(),
        ticket,
    }));
}

/// Lists the checkout's root as the surface shows, starting over on another checkout.
pub fn mount(app: &mut App) {
    let cwd = app.checkout();
    if app.right_panel.files.cwd != cwd {
        app.right_panel.files = FilesSurface {
            cwd,
            ..FilesSurface::default()
        };
    }
    let files = &app.right_panel.files;
    if files.cwd.is_some() && !files.tree.is_listed("") && !files.loading.contains("") {
        ask_listing(app, "");
    }
}

/// Opens or closes a folder, listing it the first time.
pub fn toggle_folder(app: &mut App, folder: &str) {
    if app.right_panel.files.tree.toggle(folder) && !app.right_panel.files.loading.contains(folder)
    {
        ask_listing(app, folder);
    }
}

/// Shows `path` beside the explorer.
pub fn open_file(app: &mut App, path: &str) {
    let wake = utility_wake(app);
    let files = &mut app.right_panel.files;
    let Some(cwd) = files.cwd.clone() else {
        return;
    };
    files.selected = Some(path.to_owned());
    files.file = None;
    files.lines = Arc::default();
    files.spans.replace(None);
    let ticket = files.file_feed.ask(wake);
    app.send(UiCommand::Utility(UtilityRequest::ReadProjectFile {
        cwd,
        relative_path: path.to_owned(),
        ticket,
    }));
}

/// Searches the checkout for what the filter holds.
pub fn filter_edited(app: &mut App) {
    let wake = utility_wake(app);
    let files = &mut app.right_panel.files;
    let query = files.query().to_owned();
    let Some(cwd) = files.cwd.clone() else {
        return;
    };
    if query.is_empty() {
        files.matches = None;
        return;
    }
    let ticket = files.search.ask(wake);
    app.send(UiCommand::Utility(UtilityRequest::SearchProjectFiles {
        cwd,
        query,
        ticket,
    }));
}

/// `Refresh files`: lists every listed folder again and reads the shown file again.
pub fn refresh(app: &mut App) {
    let folders: Vec<String> = app
        .right_panel
        .files
        .tree
        .listings
        .keys()
        .cloned()
        .collect();
    for folder in folders {
        ask_listing(app, &folder);
    }
    if app.right_panel.files.tree.listings.is_empty() {
        ask_listing(app, "");
    }
    if let Some(path) = app.right_panel.files.selected.clone() {
        open_file(app, &path);
    }
}

/// An `icon-xs` ghost button of the subheaders.
fn tool(
    key: &str,
    label: &str,
    glyph_icon: &'static rune::Icon,
    on: bool,
    palette: &Palette,
) -> El {
    let mut control = el()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .size(24.0, 24.0)
        .center()
        .radius(metrics::RADIUS_MD)
        .hover_group()
        .hover_fill(palette.accent)
        .child(
            glyph(
                glyph_icon,
                14.0,
                if on {
                    palette.foreground
                } else {
                    palette.muted
                },
            )
            .group_color(palette.foreground),
        );
    if on {
        control = control.checked(true).fill(palette.accent);
    }
    pointer(control)
}

/// The explorer's subheader: refresh, `Search files` and expand or collapse every folder.
fn explorer_bar(app: &App, palette: &Palette) -> El {
    let files = &app.right_panel.files;
    let kit = palette.kit();
    let search = TextInput::new(&files.filter)
        .placeholder("Search files")
        .label("Search files")
        .plain()
        .width(None)
        .height(28.0)
        .on_edit(|app: &mut App| &mut app.right_panel.files.filter)
        .on_change(|app: &mut App, _: &mut Tx| filter_edited(app))
        .build(&kit);
    let expanded = files.tree.all_expanded();
    let mut bar = row()
        .key("surfaces/files/toolbar")
        .w_full()
        .h(SUBHEADER)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border.alpha(0.6))
        .child(
            tool(
                "surfaces/files/refresh",
                if files.loading.is_empty() {
                    "Refresh files"
                } else {
                    "Refreshing…"
                },
                &icons::REFRESH,
                false,
                palette,
            )
            .on_press(refresh),
        )
        .child(
            el().key("surfaces/files/search")
                .grow(1.0)
                .min_w(0.0)
                .h(28.0)
                .child(search),
        );
    let has_folders = files
        .tree
        .listings
        .values()
        .flatten()
        .any(|entry| entry.kind == ProjectEntryKind::Directory);
    if has_folders {
        bar = bar.child(
            tool(
                "surfaces/files/expand-all",
                if expanded {
                    "Collapse all folders"
                } else {
                    "Expand all folders"
                },
                if expanded {
                    &icons::FOLD_VERTICAL
                } else {
                    &icons::ARROW_DOWN_UP
                },
                false,
                palette,
            )
            .on_press(|app: &mut App| {
                app.right_panel.files.tree.toggle_all();
                let unlisted: Vec<String> = app
                    .right_panel
                    .files
                    .tree
                    .expanded
                    .iter()
                    .filter(|folder| !app.right_panel.files.tree.is_listed(folder))
                    .cloned()
                    .collect();
                for folder in unlisted {
                    ask_listing(app, &folder);
                }
            }),
        );
    }
    bar
}

/// One explorer row: the chevron and folder, or the file, indented by its depth; the shown file
/// selected.
fn tree_row(row_model: &TreeRow, selected: bool, palette: &Palette) -> El {
    let folder = row_model.kind == ProjectEntryKind::Directory;
    let path = row_model.path.clone();
    let indent = 8.0 + INDENT * f32::from(u8::try_from(row_model.depth.min(24)).unwrap_or(24));
    let ink = if row_model.ignored {
        palette.muted
    } else {
        palette.foreground
    };
    let chevron = if folder {
        glyph(&icons::CHEVRON_RIGHT, 12.0, palette.muted).rotate(if row_model.expanded {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        })
    } else {
        el().size(12.0, 12.0)
    };
    let mark = if folder {
        if row_model.expanded {
            &icons::FOLDER
        } else {
            &icons::FOLDER_CLOSED
        }
    } else {
        &icons::FILE
    };
    let mut item = row()
        .key(format!("surfaces/files/row/{}", row_model.path))
        .role("treeitem")
        .label(row_model.name.clone())
        .w_full()
        .h(TREE_ROW)
        .pl(indent)
        .pr(8.0)
        .gap(4.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .child(chevron)
        .child(glyph(mark, 14.0, palette.muted))
        .child(
            text(row_model.name.clone())
                .font(SMALL)
                .color(ink)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if folder {
        item = item
            .expanded(row_model.expanded)
            .on_press(move |app: &mut App| toggle_folder(app, &path));
    } else {
        item = item
            .checked(selected)
            .on_press(move |app: &mut App| open_file(app, &path));
    }
    if selected {
        item.fill(palette.foreground.alpha(0.12))
    } else {
        item.hover_fill(palette.foreground.alpha(0.07))
    }
}

/// A status line of the explorer (`Loading files…`, `No matching files.`, a failure).
fn status_line(key: &str, words: String, ink: rune::Color) -> El {
    text(words)
        .key(key.to_owned())
        .role("status")
        .font(SMALL)
        .color(ink)
        .wrap()
        .w_full()
        .px(12.0)
        .py(4.0)
}

/// `FileBrowserPanel`: the subheader, what it is waiting on, then the tree.
fn explorer(app: &App, palette: &Palette) -> El {
    let files = &app.right_panel.files;
    let rows = files.rows();
    let mut pane = col()
        .key("surfaces/files/explorer")
        .role("complementary")
        .label("File explorer")
        .h_full()
        .min_h(0.0)
        .fill(palette.background)
        .child(explorer_bar(app, palette));
    if let Some(error) = files.errors.get("") {
        pane = pane.child(
            status_line(
                "surfaces/files/error",
                format!("{error} Click to retry."),
                palette.error,
            )
            .cursor(Cursor::Pointer)
            .on_press(refresh),
        );
    }
    let searching = !files.query().is_empty()
        && (files.search.is_pending()
            || files
                .matches
                .as_ref()
                .is_none_or(|(query, _)| query != files.query()));
    if searching || (files.loading.contains("") && rows.is_empty()) {
        pane = pane.child(status_line(
            "surfaces/files/loading",
            "Loading files…".to_owned(),
            palette.muted,
        ));
    } else if !files.query().is_empty() && rows.is_empty() {
        let words = match &files.matches {
            Some((_, Fetched::Failed(reason))) => format!("{reason} Click to retry."),
            Some((_, Fetched::Unsupported)) => UNSUPPORTED.to_owned(),
            _ => "No matching files.".to_owned(),
        };
        pane = pane.child(status_line("surfaces/files/none", words, palette.muted).py(16.0));
    }
    let selected = files.selected.clone();
    let count = rows.len();
    let rows = std::rc::Rc::new(rows);
    let keys = std::rc::Rc::clone(&rows);
    pane.child(
        col()
            .key("surfaces/files/tree")
            .role("tree")
            .label("Files")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(4.0)
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .key("surfaces/files/rows")
                    .w_full()
                    .py(4.0)
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        count,
                        TREE_ROW,
                        move |_: &App, index| {
                            keys.get(index)
                                .map_or_else(String::new, |row| {
                                    format!("surfaces/files/row/{}", row.path)
                                })
                                .into()
                        },
                        {
                            let palette = *palette;
                            move |_: &App, index| {
                                rows.get(index).map_or_else(el, |row| {
                                    tree_row(
                                        row,
                                        selected.as_deref() == Some(row.path.as_str()),
                                        &palette,
                                    )
                                })
                            }
                        },
                    ),
            ),
    )
}

/// The breadcrumb bar over a shown file (`FILE_SURFACE_SUBHEADER_CLASS`): the project, the
/// file's folders and name, then Copy path and the explorer toggle.
fn file_bar(app: &App, path: &str, palette: &Palette) -> El {
    let files = &app.right_panel.files;
    // `FileBreadcrumbs` leads with the project's name, not its checkout's folder.
    let project = app
        .vm
        .conversation
        .as_ref()
        .map(|conversation| conversation.project_title.clone())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| files.cwd.as_deref().map_or("", name_of).to_owned());
    let mut crumbs = row()
        .key("surfaces/files/breadcrumbs")
        .role("navigation")
        .label("File path")
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .center_y()
        .clip_rounded(0.0)
        .child(text(project).font(SMALL).color(palette.muted).shrink());
    let segments: Vec<&str> = path.split('/').collect();
    for (index, segment) in segments.iter().enumerate() {
        let last = index + 1 == segments.len();
        crumbs = crumbs
            .child(glyph(&icons::CHEVRON_RIGHT, 12.0, palette.muted.alpha(0.6)))
            .child(if last {
                // The file's own name stays whole; the folders above it give way.
                text((*segment).to_owned())
                    .font(type_::SMALL_MEDIUM)
                    .color(palette.foreground)
            } else {
                text((*segment).to_owned())
                    .font(SMALL)
                    .color(palette.muted)
                    .truncate()
                    .shrink()
            });
    }
    let copy_path = path.to_owned();
    row()
        .key("surfaces/files/file-bar")
        .w_full()
        .h(SUBHEADER)
        .px(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border.alpha(0.6))
        .child(crumbs)
        .child(
            tool(
                "surfaces/files/copy-path",
                "Copy path",
                &icons::COPY,
                false,
                palette,
            )
            .on_press_tx(move |app: &mut App, tx: &mut Tx| {
                tx.copy(copy_path.clone());
                app.store.update(|state| {
                    state.push_notice(t3_client_runtime::store::NoticeTone::Info, "Path copied");
                });
            }),
        )
        .child(
            tool(
                "surfaces/files/toggle-explorer",
                if files.explorer_open {
                    "Hide file explorer"
                } else {
                    "Show file explorer"
                },
                &icons::FOLDER_TREE,
                files.explorer_open,
                palette,
            )
            .on_press(|app: &mut App| {
                app.right_panel.files.explorer_open = !app.right_panel.files.explorer_open;
            }),
        )
}

/// A centred line under the breadcrumbs: a read under way, a binary file or a failure.
fn viewer_note(key: &str, words: String, ink: rune::Color) -> El {
    col()
        .key(key.to_owned())
        .role("status")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .center()
        .padding(24.0)
        .child(
            text(words)
                .font(SMALL)
                .color(ink)
                .wrap()
                .align(rune::Align::Center),
        )
}

/// `ReadOnlySourcePreview`: the numbered, highlighted lines, built only where they show.
fn code_view(
    app: &App,
    file: &t3_client_runtime::project_files::ProjectFile,
    palette: &Palette,
) -> El {
    let files = &app.right_panel.files;
    let lines = Arc::clone(&files.lines);
    let spans = files.spans(palette.dark);
    let digits = lines.len().max(1).to_string().len();
    let gutter = 16.0 + 7.2 * f32::from(u8::try_from(digits).unwrap_or(8));
    let mut view = col()
        .key("surfaces/files/viewer")
        .w_full()
        .grow(1.0)
        .min_h(0.0);
    if file.truncated {
        view = view.child(
            text(format!(
                "Preview limited to the first 1 MB of a {} byte file.",
                group_thousands(file.byte_length)
            ))
            .key("surfaces/files/truncated")
            .font(TextStyle::new(11.0, 400.0).lh(16.0))
            .color(palette.warning)
            .w_full()
            .px(12.0)
            .py(6.0)
            .fill(palette.warning.alpha(0.08))
            .border_sides([0.0, 0.0, 1.0, 0.0], palette.warning.alpha(0.2)),
        );
    }
    let count = lines.len();
    let number_ink = palette.muted.alpha(0.7);
    let code_ink = palette.foreground;
    view.child(
        col()
            .key("surfaces/files/code")
            .role("code")
            .label(format!("{} contents", file.relative_path))
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .key("surfaces/files/lines")
                    .w_full()
                    .py(8.0)
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        count,
                        CODE_LINE,
                        |_: &App, index| format!("surfaces/files/line/{}", index + 1).into(),
                        move |_: &App, index| {
                            let line = lines.get(index).cloned().unwrap_or_default();
                            row()
                                .w_full()
                                .h(CODE_LINE)
                                .center_y()
                                .child(
                                    el().w(gutter).pr(12.0).justify_end().child(
                                        text((index + 1).to_string())
                                            .font(CODE)
                                            .color(number_ink)
                                            .font_features([(*b"tnum", 1)]),
                                    ),
                                )
                                .child(
                                    text(if line.is_empty() {
                                        " ".to_owned()
                                    } else {
                                        line
                                    })
                                    .spans(spans.get(index).cloned().unwrap_or_default())
                                    .font(CODE)
                                    .color(code_ink)
                                    .truncate()
                                    .selectable(true)
                                    .cursor(Cursor::Text)
                                    .shrink(),
                                )
                        },
                    ),
            ),
    )
}

/// `12,345`.
fn group_thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// The shown file: its read's state, else its lines.
fn viewer(app: &App, path: &str, palette: &Palette) -> El {
    match &app.right_panel.files.file {
        None => viewer_note(
            "surfaces/files/reading",
            "Loading…".to_owned(),
            palette.muted,
        ),
        Some(Fetched::Ready(FilePreview::Binary)) => viewer_note(
            "surfaces/files/binary",
            "The file is binary and cannot be displayed as text.".to_owned(),
            palette.muted,
        ),
        Some(Fetched::Ready(FilePreview::Text(file))) if file.exists == Some(false) => viewer_note(
            "surfaces/files/missing",
            format!("{path} no longer exists."),
            palette.muted,
        ),
        Some(Fetched::Ready(FilePreview::Text(file))) => code_view(app, file, palette),
        Some(Fetched::Unsupported) => viewer_note(
            "surfaces/files/read-error",
            UNSUPPORTED.to_owned(),
            palette.muted,
        ),
        Some(Fetched::Failed(reason)) => {
            viewer_note("surfaces/files/read-error", reason.clone(), palette.error)
        }
    }
}

/// The Files surface `width` points wide.
pub fn surface(app: &App, palette: &Palette, width: f32) -> El {
    let files = &app.right_panel.files;
    if files.cwd.is_none() {
        return empty_state(
            "surfaces/files/unavailable",
            crate::view::surfaces::icon(Surface::Files),
            Surface::Files.label(),
            "Open a project to browse its files.",
            None,
            palette,
        );
    }
    let Some(path) = files.selected.clone() else {
        return col()
            .key("surfaces/files")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(explorer(app, palette).w_full().grow(1.0));
    };
    let mut body = row()
        .key("surfaces/files/body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(
            col()
                .key("surfaces/files/preview")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(viewer(app, &path, palette)),
        );
    if files.explorer_open {
        let explorer_width = EXPLORER_WIDTH.min((width - 256.0).max(160.0));
        body = body.child(
            explorer(app, palette)
                .w(explorer_width)
                .border_sides([1.0, 0.0, 0.0, 0.0], palette.border.alpha(0.6)),
        );
    }
    col()
        .key("surfaces/files")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(file_bar(app, &path, palette))
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::group_thousands;

    #[test]
    fn sizes_group_by_thousands() {
        assert_eq!(group_thousands(999), "999");
        assert_eq!(group_thousands(1_048_576), "1,048,576");
    }
}
