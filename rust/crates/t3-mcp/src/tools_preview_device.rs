//! The preview, device and HTML MCP tools (`apps/server/src/mcp/toolkits/{preview,
//! previewControls,device,html}`).
//!
//! The descriptors come from `golden/mcp/tools_list.json`, which the TypeScript toolkits export, so
//! the argument validation and the read-only/write split follow the real schemas. The in-process
//! behaviour is a state stub: preview tabs and stored HTML pages live in
//! [`PreviewDeviceState`], while every tool that needs a runtime this server does not host in
//! process (a live browser, a simulator, a file-backed HTML render) reports
//! [`ToolError::Unavailable`] after the authorization, argument validation and security checks ran.

use std::sync::{LazyLock, Mutex};

use serde_json::{Map, Value, json};
use t3_contracts::js::{js_length, js_trim};

use crate::tools::{ToolContext, ToolError};

const TOOLS_LIST: &str = include_str!("../../../golden/mcp/tools_list.json");

/// The tools of this module, in the order `tool_descriptors()` lists them.
const OWNED: [&str; 20] = [
    "preview_status",
    "preview_open",
    "preview_dialog",
    "preview_navigate",
    "preview_resize",
    "preview_set_appearance",
    "preview_snapshot",
    "preview_act",
    "preview_evaluate",
    "preview_wait_for",
    "preview_recording_start",
    "preview_recording_stop",
    "t3_preview_list",
    "t3_preview_close",
    "device_list",
    "device_open",
    "device_screenshot",
    "device_close",
    "html_preview",
    "html_render",
];

/// What a live-browser tool reports: this server keeps no browser in process.
const NO_LIVE_BROWSER: &str =
    "No live browser is attached to this server; open the preview in a T3 Code client.";
/// What a device tool reports: no simulator or emulator runtime is attached here.
const NO_DEVICE_RUNTIME: &str = "No simulator or emulator runtime is attached to this server; open the device in a T3 Code client.";
/// What a file-backed HTML call reports: this port never reads files from disk.
const NO_HTML_FILES: &str =
    "This server does not read HTML files from disk; pass inline `html` instead.";

/// Most preview tabs one server keeps (`MAX_TABS`).
const MAX_TABS: usize = 32;
/// Most stored HTML pages one server keeps (`MAX_PREVIEWS`).
const MAX_PREVIEWS: usize = 32;
/// Most bytes of inline HTML one stored page may carry (2 MiB).
const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
/// The `html_preview` width when the caller does not name one (`HTML_RENDER_COLUMN_WIDTH`).
const DEFAULT_HTML_WIDTH: u64 = 728;
/// The smallest `html_preview` width.
const MIN_HTML_WIDTH: u64 = 240;
/// The largest `html_preview` width.
const MAX_HTML_WIDTH: u64 = 1600;
/// The `serverEpoch` of the preview list result: this process hosts the previews.
const SERVER_EPOCH: &str = "t3-preview-server";
/// The `message` `html_render` returns, as `html/handlers.ts` writes it.
const HTML_RENDER_MESSAGE: &str = "Shown to the reader above your reply. Don't mention or describe the page; reply with only what it doesn't already say.";

static OWNED_TOOLS: LazyLock<Vec<Value>> = LazyLock::new(owned_descriptors);

/// The `tools/list` descriptors of the preview, device and HTML tools, in the order the ticket
/// fixes, with the export-only `toolkit` key removed.
#[must_use]
pub fn tool_descriptors() -> Vec<Value> {
    OWNED_TOOLS.clone()
}

/// Runs a preview, device or HTML tool; `None` when `name` is not one of this module's tools.
///
/// # Errors
/// A refused write, bad arguments, an unsafe URL or path, an unknown tab, or a runtime this server
/// does not have.
// The frozen dispatcher awaits every module alike; this one keeps all of its state in memory.
#[allow(clippy::unused_async)]
pub async fn call_tool(
    ctx: &ToolContext<'_>,
    name: &str,
    arguments: &Value,
) -> Option<Result<Value, ToolError>> {
    if !OWNED.contains(&name) {
        return None;
    }
    Some(dispatch(ctx, name, arguments))
}

/// Reads the golden descriptor list, keeps only [`OWNED`] and drops the `toolkit` key.
fn owned_descriptors() -> Vec<Value> {
    let parsed = serde_json::from_str::<Value>(TOOLS_LIST);
    let Ok(Value::Object(list)) = parsed else {
        return Vec::new();
    };
    let Some(Value::Array(tools)) = list.get("tools") else {
        return Vec::new();
    };
    OWNED
        .iter()
        .filter_map(|wanted| {
            let tool = tools
                .iter()
                .find(|tool| tool.get("name").and_then(Value::as_str) == Some(*wanted))?;
            let mut descriptor = tool.as_object()?.clone();
            descriptor.remove("toolkit");
            Some(Value::Object(descriptor))
        })
        .collect()
}

/// The golden descriptor of one owned tool.
fn descriptor_for(name: &str) -> Option<Value> {
    OWNED_TOOLS
        .iter()
        .find(|descriptor| descriptor.get("name").and_then(Value::as_str) == Some(name))
        .cloned()
}

/// Authorizes, validates and runs one owned tool.
fn dispatch(ctx: &ToolContext<'_>, name: &str, arguments: &Value) -> Result<Value, ToolError> {
    let Some(descriptor) = descriptor_for(name) else {
        return Err(ToolError::Orchestration {
            message: format!("No descriptor is exported for {name}."),
        });
    };
    ctx.access.authorize(name, arguments)?;
    let schema = descriptor.get("inputSchema").unwrap_or(&Value::Null);
    validate(schema, arguments)?;
    let state = ctx.preview_device;
    match name {
        "preview_status" => preview_status(state, arguments),
        "preview_open" => preview_open(state, arguments),
        "preview_navigate" => preview_navigate(state, arguments),
        "preview_resize" => preview_resize(state, arguments),
        "preview_set_appearance" => preview_set_appearance(state, arguments),
        "preview_dialog"
        | "preview_snapshot"
        | "preview_act"
        | "preview_evaluate"
        | "preview_wait_for"
        | "preview_recording_start"
        | "preview_recording_stop" => live_browser_tool(state, arguments),
        "t3_preview_list" => preview_list(state),
        "t3_preview_close" => preview_close(state, arguments),
        "device_list" => Ok(device_list()),
        "device_open" | "device_screenshot" => {
            let _ = arguments;
            Err(unavailable(NO_DEVICE_RUNTIME))
        }
        "device_close" => Ok(json!({})),
        "html_preview" => html_preview(state, arguments),
        "html_render" => html_render(state, arguments),
        _ => Err(ToolError::UnknownTool {
            name: name.to_owned(),
        }),
    }
}

/// A tool this server cannot run because a runtime is missing.
fn unavailable(message: &str) -> ToolError {
    ToolError::Unavailable {
        message: message.to_owned(),
    }
}

fn invalid(message: impl Into<String>) -> ToolError {
    ToolError::InvalidRequest {
        message: message.into(),
    }
}

fn lock_tabs(
    tabs: &Mutex<Vec<PreviewTab>>,
) -> Result<std::sync::MutexGuard<'_, Vec<PreviewTab>>, ToolError> {
    tabs.lock().map_err(|_| ToolError::Orchestration {
        message: "The preview tab state is unavailable.".to_owned(),
    })
}

fn lock_pages(
    pages: &Mutex<Vec<HtmlPage>>,
) -> Result<std::sync::MutexGuard<'_, Vec<HtmlPage>>, ToolError> {
    pages.lock().map_err(|_| ToolError::Orchestration {
        message: "The stored HTML page state is unavailable.".to_owned(),
    })
}

fn bump_revision(revision: &Mutex<u64>) -> Result<u64, ToolError> {
    let mut revision = revision.lock().map_err(|_| ToolError::Orchestration {
        message: "The preview state is unavailable.".to_owned(),
    })?;
    *revision = revision.saturating_add(1);
    Ok(*revision)
}

/// A preview tab one `preview_open` created.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PreviewTab {
    id: String,
    url: Option<String>,
    width: Option<u64>,
    height: Option<u64>,
    appearance: Option<String>,
}

impl PreviewTab {
    /// The status shape of this tab, as `previewAutomation.ts` writes it.
    fn status(&self, visible: bool) -> Value {
        json!({
            "tabId": self.id,
            "url": self.url,
            "visible": visible,
            "owner": "agent",
            "ownedByCaller": true,
        })
    }

    /// The viewport setting of this tab, as `preview.ts` writes it.
    fn viewport_setting(&self) -> Value {
        match (&self.width, &self.height) {
            (Some(width), Some(height)) => json!({
                "_tag": "freeform",
                "width": width,
                "height": height,
            }),
            _ => json!({ "_tag": "fill" }),
        }
    }
}

/// A stored inline HTML page, keyed by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HtmlPage {
    id: String,
    width: u64,
    bytes: u64,
}

/// In-process state the preview, device and HTML tools keep between calls.
#[derive(Debug, Default)]
pub struct PreviewDeviceState {
    tabs: Mutex<Vec<PreviewTab>>,
    pages: Mutex<Vec<HtmlPage>>,
    revision: Mutex<u64>,
}

/// A 12-hex-digit random id with `prefix`, as `tab-<hex>` and `html-<hex>` ids are shaped.
fn random_id(prefix: &str) -> Result<String, ToolError> {
    let mut bytes = [0_u8; 6];
    getrandom::fill(&mut bytes).map_err(|_| ToolError::Orchestration {
        message: "Could not draw random bytes for a new preview id.".to_owned(),
    })?;
    let hex = bytes.iter().fold(String::new(), |mut hex, byte| {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    Ok(format!("{prefix}-{hex}"))
}

/// Trims `value`, refuses anything but an `http(s)` URL or a bare host, and returns the URL this
/// port would load (`https://` for a bare host).
///
/// # Errors
/// `InvalidRequest` for a non-http scheme, an empty authority, embedded whitespace or control
/// characters.
fn checked_preview_url(value: &str) -> Result<String, ToolError> {
    let trimmed = js_trim(value);
    if trimmed.is_empty() {
        return Err(invalid("url must not be empty."));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(invalid(
            "url must not contain whitespace or control characters.",
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    let candidate = if lower.starts_with("https://") || lower.starts_with("http://") {
        trimmed.to_owned()
    } else {
        // A bare host may carry a port (`localhost:5173`, `[::1]:5173`); any `scheme:` is refused.
        let head = trimmed.split(['/', '?', '#']).next().unwrap_or(trimmed);
        let (host, port) = match head.strip_prefix('[') {
            Some(inner) => match inner.split_once(']') {
                Some((address, rest)) => (format!("[{address}]"), rest.strip_prefix(':')),
                None => (head.to_owned(), None),
            },
            None => match head.split_once(':') {
                Some((host, port)) => (host.to_owned(), Some(port)),
                None => (head.to_owned(), None),
            },
        };
        let bad_port = port
            .is_some_and(|port| port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()));
        let stray = head.starts_with('[') && !head[host.len()..].is_empty() && port.is_none();
        if bad_port || stray {
            return Err(invalid(format!(
                "url `{trimmed}` is not allowed; this server loads only http:// and https:// URLs."
            )));
        }
        let loopback = matches!(
            host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "[::1]"
        );
        format!("{}{trimmed}", if loopback { "http://" } else { "https://" })
    };
    let parsed = url::Url::parse(&candidate).map_err(|_| {
        invalid(format!(
            "url `{trimmed}` is not allowed; this server loads only http:// and https:// URLs."
        ))
    })?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(invalid("url must name a host without credentials."));
    }
    Ok(candidate)
}

/// Trims `value` and refuses an empty path, control characters, a `..` segment or a non-HTML file.
///
/// # Errors
/// `InvalidRequest` when the path is not a plain `.html` or `.htm` file path.
fn checked_preview_path(value: &str) -> Result<String, ToolError> {
    let trimmed = js_trim(value);
    if trimmed.is_empty() {
        return Err(invalid("path must not be empty."));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(invalid("path must not contain control characters."));
    }
    if trimmed.split(['/', '\\']).any(|part| part == "..") {
        return Err(invalid("path must not contain `..` segments."));
    }
    let is_html = trimmed.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("html") || extension.eq_ignore_ascii_case("htm")
    });
    if !is_html {
        return Err(invalid("path must name a .html or .htm file."));
    }
    Ok(trimmed.to_owned())
}

/// The `target` argument: an `environment-port` target, or a `url` target, resolved to a URL.
fn target_url(target: &Value) -> Result<String, ToolError> {
    let kind = target
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match kind {
        "environment-port" => {
            let Some(port) = target.get("port").and_then(Value::as_u64) else {
                return Err(invalid(
                    "target.port is required for an environment-port target.",
                ));
            };
            if !(1..=65535).contains(&port) {
                return Err(invalid("target.port must be between 1 and 65535."));
            }
            let protocol = target
                .get("protocol")
                .and_then(Value::as_str)
                .unwrap_or("http");
            let path = target.get("path").and_then(Value::as_str).unwrap_or("");
            // A path like `@evil.example/` would move the authority off localhost.
            if !(path.is_empty() || path.starts_with(['/', '?', '#']))
                || path.chars().any(|ch| ch.is_control() || ch.is_whitespace())
            {
                return Err(invalid(
                    "target.path must start with `/`, `?` or `#` and hold no whitespace.",
                ));
            }
            Ok(format!("{protocol}://localhost:{port}{path}"))
        }
        "url" => {
            let url = target
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("target.url is required for a url target."))?;
            checked_preview_url(url)
        }
        _ => Err(invalid(format!(
            "target.kind `{kind}` is not supported by this tool."
        ))),
    }
}

/// The URL a `preview_open` or `preview_navigate` call names, with `target` winning over `url`.
fn requested_url(arguments: &Value) -> Result<Option<String>, ToolError> {
    if let Some(target) = arguments.get("target").filter(|target| !target.is_null()) {
        return target_url(target).map(Some);
    }
    match arguments.get("url").and_then(Value::as_str) {
        Some(url) => checked_preview_url(url).map(Some),
        None => Ok(None),
    }
}

/// The `PreviewAutomationStatus` of `tab`, plus every open tab.
fn status_value(
    state: &PreviewDeviceState,
    tab: Option<&PreviewTab>,
    visible: bool,
) -> Result<Value, ToolError> {
    let tabs = lock_tabs(&state.tabs)?;
    let mut out = Map::new();
    out.insert("available".to_owned(), json!(true));
    out.insert("visible".to_owned(), json!(visible));
    out.insert(
        "tabId".to_owned(),
        tab.map_or(Value::Null, |tab| json!(tab.id.clone())),
    );
    out.insert(
        "url".to_owned(),
        tab.and_then(|tab| tab.url.clone())
            .map_or(Value::Null, Value::from),
    );
    out.insert("title".to_owned(), json!(null));
    out.insert("loading".to_owned(), json!(false));
    out.insert(
        "tabs".to_owned(),
        Value::Array(tabs.iter().map(|tab| tab.status(true)).collect()),
    );
    out.insert("profiles".to_owned(), json!([]));
    Ok(Value::Object(out))
}

/// Mutates the tab a targeted tool acts on in place, under one lock, and returns its new state, so
/// a concurrent call never sees or overwrites a stale copy.
fn update_tab(
    state: &PreviewDeviceState,
    arguments: &Value,
    change: impl FnOnce(&mut PreviewTab),
) -> Result<PreviewTab, ToolError> {
    let mut tabs = lock_tabs(&state.tabs)?;
    let tab = match arguments.get("tabId").and_then(Value::as_str) {
        Some(tab_id) => tabs
            .iter_mut()
            .find(|tab| tab.id == tab_id)
            .ok_or_else(|| invalid(format!("preview tab `{tab_id}` is not open.")))?,
        None => tabs
            .last_mut()
            .ok_or_else(|| invalid("No preview tab is open; call `preview_open` first."))?,
    };
    change(tab);
    let updated = tab.clone();
    drop(tabs);
    bump_revision(&state.revision)?;
    Ok(updated)
}

/// The tab a targeted tool acts on: the named one, or the newest tab when no `tabId` is given.
fn resolve_tab(state: &PreviewDeviceState, arguments: &Value) -> Result<PreviewTab, ToolError> {
    let tabs = lock_tabs(&state.tabs)?;
    if let Some(tab_id) = arguments.get("tabId").and_then(Value::as_str) {
        return tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .cloned()
            .ok_or_else(|| invalid(format!("preview tab `{tab_id}` is not open.")));
    }
    tabs.last()
        .cloned()
        .ok_or_else(|| invalid("No preview tab is open; call `preview_open` first."))
}

/// `preview_status`: the state of one tab, or of the server when no `tabId` is named.
fn preview_status(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    let tabs = lock_tabs(&state.tabs)?;
    let tab = match arguments.get("tabId").and_then(Value::as_str) {
        Some(tab_id) => Some(
            tabs.iter()
                .find(|tab| tab.id == tab_id)
                .ok_or_else(|| invalid(format!("preview tab `{tab_id}` is not open.")))?
                .clone(),
        ),
        None => None,
    };
    drop(tabs);
    status_value(state, tab.as_ref(), tab.is_some())
}

/// `preview_open`: a new tab holding the requested URL, size and appearance.
fn preview_open(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    let url = requested_url(arguments)?;
    let width = arguments.get("width").and_then(Value::as_u64);
    let height = arguments.get("height").and_then(Value::as_u64);
    let appearance = arguments
        .get("appearance")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let open = arguments
        .get("open")
        .and_then(Value::as_bool)
        .or_else(|| arguments.get("show").and_then(Value::as_bool))
        .unwrap_or(true);
    let reuse = arguments
        .get("reuseExistingTab")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let named_tab = arguments.get("tabId").and_then(Value::as_str);

    let mut tabs = lock_tabs(&state.tabs)?;
    let existing = if reuse {
        match named_tab {
            Some(tab_id) => tabs.iter().position(|tab| tab.id == tab_id),
            None => None,
        }
    } else {
        None
    };
    if let Some(index) = existing
        && let Some(tab) = tabs.get_mut(index)
    {
        {
            if url.is_some() {
                tab.url.clone_from(&url);
            }
            if width.is_some() {
                tab.width = width;
            }
            if height.is_some() {
                tab.height = height;
            }
            if appearance.is_some() {
                tab.appearance = appearance;
            }
            let tab = tab.clone();
            drop(tabs);
            bump_revision(&state.revision)?;
            return status_value(state, Some(&tab), open);
        }
    }
    if tabs.len() >= MAX_TABS {
        return Err(invalid(format!(
            "This server already holds {MAX_TABS} preview tabs; close one first."
        )));
    }
    let tab = PreviewTab {
        id: random_id("tab")?,
        url,
        width,
        height,
        appearance,
    };
    tabs.push(tab.clone());
    drop(tabs);
    bump_revision(&state.revision)?;
    status_value(state, Some(&tab), open)
}

/// `preview_navigate`: loads a new URL in an open tab.
fn preview_navigate(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    let url = requested_url(arguments)?
        .ok_or_else(|| invalid("preview_navigate needs a `url` or a `target`."))?;
    let tab = update_tab(state, arguments, |tab| tab.url = Some(url))?;
    status_value(state, Some(&tab), true)
}

/// `preview_resize`: the CSS size of a tab's viewport.
fn preview_resize(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    let sized = matches!(
        arguments.get("mode").and_then(Value::as_str),
        Some("freeform" | "preset")
    );
    let tab = update_tab(state, arguments, |tab| {
        if sized {
            tab.width = arguments.get("width").and_then(Value::as_u64);
            tab.height = arguments.get("height").and_then(Value::as_u64);
        } else {
            tab.width = None;
            tab.height = None;
        }
    })?;
    let setting = tab.viewport_setting();
    let viewport = match (tab.width, tab.height) {
        (Some(width), Some(height)) => Some(json!({ "width": width, "height": height })),
        _ => None,
    };
    let mut out = Map::new();
    out.insert("tabId".to_owned(), json!(tab.id));
    out.insert("setting".to_owned(), setting);
    if let Some(viewport) = viewport {
        out.insert("viewport".to_owned(), viewport);
    }
    Ok(Value::Object(out))
}

/// `preview_set_appearance`: the `prefers-color-scheme` of a tab.
fn preview_set_appearance(
    state: &PreviewDeviceState,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let color_scheme = arguments
        .get("colorScheme")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let tab = update_tab(state, arguments, |tab| {
        tab.appearance = Some(color_scheme.clone());
    })?;
    Ok(json!({ "tabId": tab.id, "colorScheme": color_scheme }))
}

/// The live-browser tools: authorized and validated here, but no browser is attached in process.
fn live_browser_tool(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    resolve_tab(state, arguments)?;
    Err(unavailable(NO_LIVE_BROWSER))
}

/// `t3_preview_list`: the tabs this server hosts, oldest first.
fn preview_list(state: &PreviewDeviceState) -> Result<Value, ToolError> {
    let tabs = lock_tabs(&state.tabs)?;
    let revision = state
        .revision
        .lock()
        .map_err(|_| ToolError::Orchestration {
            message: "The preview state is unavailable.".to_owned(),
        })?;
    let sessions: Vec<Value> = tabs
        .iter()
        .map(|tab| {
            json!({
                "tabId": tab.id,
                "url": tab.url,
                "runtime": "server",
                "visible": true,
                "colorScheme": tab.appearance,
                "viewport": tab.viewport_setting(),
            })
        })
        .collect();
    Ok(json!({
        "sessions": sessions,
        "serverEpoch": SERVER_EPOCH,
        "revision": *revision,
        "nextCursor": null,
    }))
}

/// `t3_preview_close`: drops one tab and reports whether it existed.
fn preview_close(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    let Some(tab_id) = arguments.get("tabId").and_then(Value::as_str) else {
        return Err(invalid("tabId is required."));
    };
    let mut tabs = lock_tabs(&state.tabs)?;
    let before = tabs.len();
    tabs.retain(|tab| tab.id != tab_id);
    let closed = tabs.len() != before;
    drop(tabs);
    if closed {
        bump_revision(&state.revision)?;
    }
    Ok(json!({ "closed": closed }))
}

/// `device_list`: no device host is reachable from this server.
fn device_list() -> Value {
    json!({
        "hostStatuses": {},
        "hosts": [],
        "devices": [],
        "open": [],
    })
}

/// The stored HTML page a call names: inline HTML is stored, a file path is refused because this
/// port never reads the disk.
fn html_source(state: &PreviewDeviceState, arguments: &Value) -> Result<HtmlPage, ToolError> {
    let html = arguments.get("html").and_then(Value::as_str);
    let path = arguments.get("path").and_then(Value::as_str);
    match (html, path) {
        (None, Some(path)) => {
            checked_preview_path(path)?;
            Err(unavailable(NO_HTML_FILES))
        }
        (Some(html), None) => {
            let bytes = html.len();
            if bytes > MAX_HTML_BYTES {
                return Err(invalid(format!(
                    "Inline HTML is limited to {MAX_HTML_BYTES} bytes; this page is {bytes} bytes."
                )));
            }
            let width = arguments
                .get("width")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_HTML_WIDTH);
            if !(MIN_HTML_WIDTH..=MAX_HTML_WIDTH).contains(&width) {
                return Err(invalid(format!(
                    "width must be between {MIN_HTML_WIDTH} and {MAX_HTML_WIDTH} CSS pixels."
                )));
            }
            let mut pages = lock_pages(&state.pages)?;
            if pages.len() >= MAX_PREVIEWS {
                pages.remove(0);
            }
            let page = HtmlPage {
                id: random_id("html")?,
                width,
                bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
            };
            pages.push(page.clone());
            drop(pages);
            bump_revision(&state.revision)?;
            Ok(page)
        }
        (Some(_), Some(_)) | (None, None) => Err(invalid("Pass exactly one of html or path.")),
    }
}

/// `html_preview`: stores the page in memory and reports what a render would have produced. The
/// rasterizer is not in this port, so the page carries no measured height and no PNG bytes.
fn html_preview(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    let page = html_source(state, arguments)?;
    Ok(json!({
        "previewId": page.id,
        "width": page.width,
        "contentHeight": 0,
        "capturedHeight": 0,
        "consoleMessages": [],
        "screenshot": {
            "mimeType": "image/png",
            "data": "",
            "width": page.width,
            "height": 0,
        },
    }))
}

/// `html_render`: stores the page in memory and returns its reference, as `html/handlers.ts` does.
fn html_render(state: &PreviewDeviceState, arguments: &Value) -> Result<Value, ToolError> {
    let title = arguments
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("title is required."))?;
    let height = arguments
        .get("height")
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid("height is required."))?;
    if !(80..=2000).contains(&height) {
        return Err(invalid("height must be between 80 and 2000 CSS pixels."));
    }
    let page = html_source(state, arguments)?;
    Ok(json!({
        "htmlRender": {
            "attachmentId": page.id,
            "title": title,
            "height": height,
        },
        "message": HTML_RENDER_MESSAGE,
    }))
}

/// Validates `args` against a JSON schema: unknown keys when `additionalProperties` is false,
/// missing `required` keys, and every `type`, `enum`, `minLength`, `maxLength`, `minimum`,
/// `maximum`, `exclusiveMinimum`, `exclusiveMaximum` and `maxItems` constraint.
fn validate(schema: &Value, args: &Value) -> Result<(), ToolError> {
    validate_at(schema, args, "")
}

/// [`validate`] with a field path prefix for its messages.
fn validate_at(schema: &Value, args: &Value, path: &str) -> Result<(), ToolError> {
    if !args.is_object() {
        return Err(invalid("arguments must be a JSON object."));
    }
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return Ok(());
    };
    if let Some(required) = schema.get("required").and_then(Value::as_array) {
        for field in required.iter().filter_map(Value::as_str) {
            if args.get(field).is_none_or(Value::is_null) {
                return Err(invalid(format!("{} is required.", field_path(path, field))));
            }
        }
    }
    let closed = schema.get("additionalProperties").and_then(Value::as_bool) == Some(false);
    for (field, value) in args.as_object().into_iter().flatten() {
        match properties.get(field) {
            Some(property) => validate_value(property, value, &field_path(path, field))?,
            None if closed => {
                return Err(invalid(format!(
                    "{} is not an accepted field.",
                    field_path(path, field)
                )));
            }
            None => {}
        }
    }
    Ok(())
}

/// The dotted path of one nested field.
fn field_path(path: &str, field: &str) -> String {
    if path.is_empty() {
        field.to_owned()
    } else {
        format!("{path}.{field}")
    }
}

/// Validates one argument value against its schema entry.
fn validate_value(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => validate_at(schema, value, path),
        Some("array") => validate_array(schema, value, path),
        Some("string") => validate_string(schema, value, path),
        Some("integer") => validate_integer(schema, value, path),
        Some("number") => {
            if value.as_f64().is_none() {
                return Err(invalid(format!("{path} must be a number.")));
            }
            Ok(())
        }
        Some("boolean") => {
            if value.as_bool().is_none() {
                return Err(invalid(format!("{path} must be a boolean.")));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Validates an array argument: `maxItems` and its `items` schema.
fn validate_array(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(items) = value.as_array() else {
        return Err(invalid(format!("{path} must be an array.")));
    };
    if let Some(max_items) = schema.get("maxItems").and_then(Value::as_u64)
        && u64::try_from(items.len()).unwrap_or(u64::MAX) > max_items
    {
        return Err(invalid(format!("{path} takes at most {max_items} items.")));
    }
    if let Some(item_schema) = schema.get("items") {
        for (index, item) in items.iter().enumerate() {
            validate_value(item_schema, item, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

/// Validates a string argument: `minLength`, `maxLength` (UTF-16 code units) and `enum`.
fn validate_string(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(format!("{path} must be a string.")));
    };
    if let Some(minimum) = schema.get("minLength").and_then(Value::as_u64)
        && u64::try_from(js_length(text)).unwrap_or(u64::MAX) < minimum
    {
        return Err(invalid(format!(
            "{path} must be at least {minimum} characters."
        )));
    }
    if let Some(maximum) = schema.get("maxLength").and_then(Value::as_u64)
        && u64::try_from(js_length(text)).unwrap_or(u64::MAX) > maximum
    {
        return Err(invalid(format!(
            "{path} must be at most {maximum} characters."
        )));
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(&value.clone())
    {
        return Err(invalid(format!(
            "{path} must be one of the accepted values."
        )));
    }
    Ok(())
}

/// Validates an integer argument: `minimum`, `maximum` and the exclusive bounds.
fn validate_integer(schema: &Value, value: &Value, path: &str) -> Result<(), ToolError> {
    let Some(number) = value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|number| i64::try_from(number).ok()))
    else {
        return Err(invalid(format!("{path} must be an integer.")));
    };
    if let Some(minimum) = schema.get("minimum").and_then(Value::as_i64)
        && number < minimum
    {
        return Err(invalid(format!("{path} must be at least {minimum}.")));
    }
    if let Some(maximum) = schema.get("maximum").and_then(Value::as_i64)
        && number > maximum
    {
        return Err(invalid(format!("{path} must be at most {maximum}.")));
    }
    if let Some(minimum) = schema.get("exclusiveMinimum").and_then(Value::as_i64)
        && number <= minimum
    {
        return Err(invalid(format!("{path} must be greater than {minimum}.")));
    }
    if let Some(maximum) = schema.get("exclusiveMaximum").and_then(Value::as_i64)
        && number >= maximum
    {
        return Err(invalid(format!("{path} must be less than {maximum}.")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{ModeLimit, ToolAccess, ToolContext};
    use serde_json::json;
    use t3_sqlite::pool::SqlitePool;

    const WRITER_SCOPES: [&str; 2] = ["orchestration:read", "orchestration:operate"];

    async fn test_pool() -> SqlitePool {
        let path = tempfile::NamedTempFile::new()
            .expect("temp file")
            .into_temp_path();
        let pool = SqlitePool::open(&path, 1).expect("pool");
        pool.write(|conn| t3_sqlite::migrations::run_all(conn).map(|_| ()))
            .await
            .expect("migrate");
        pool
    }

    fn access(scopes: &[&str], mode_limit: Option<ModeLimit>) -> ToolAccess {
        ToolAccess {
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            mode_limit,
        }
    }

    fn read_only() -> ToolAccess {
        access(&["orchestration:read"], None)
    }

    fn writer() -> ToolAccess {
        access(&WRITER_SCOPES, None)
    }

    fn is_write(name: &str) -> bool {
        crate::tools::tool_tier(name, &json!({})) != crate::tools::ToolTier::Reads
    }

    #[test]
    fn descriptors_are_the_owned_golden_tools_in_order() {
        let descriptors = tool_descriptors();
        assert_eq!(
            descriptors.len(),
            OWNED.len(),
            "every owned tool is described"
        );
        let names: Vec<&str> = descriptors
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, OWNED.to_vec(), "descriptor order matches OWNED");
        for descriptor in &descriptors {
            assert!(
                descriptor.get("toolkit").is_none(),
                "descriptor {} drops the toolkit key",
                descriptor["name"]
            );
            assert!(
                descriptor.get("inputSchema").is_some(),
                "descriptor {} keeps its inputSchema",
                descriptor["name"]
            );
        }
    }

    #[test]
    fn unowned_tools_are_not_served_here() {
        assert!(descriptor_for("t3_thread_read").is_none());
        assert_eq!(
            OWNED_TOOLS.len(),
            OWNED.len(),
            "golden list has every owned tool"
        );
    }

    #[tokio::test]
    async fn read_only_callers_are_refused_every_write() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let reader = read_only();
        let writes: Vec<&str> = OWNED
            .iter()
            .copied()
            .filter(|name| is_write(name))
            .collect();
        assert!(!writes.is_empty(), "some owned tools are writes");
        let mut checked = 0_usize;
        for name in &writes {
            let ctx = ToolContext {
                pool: &pool,
                access: &reader,
                platform: &crate::tools_platform::PlatformState::default(),
                preview_device: &state,
                orchestrator: None,
            };
            let result = call_tool(&ctx, name, &json!({})).await.expect("owned");
            assert_eq!(
                result,
                Err(ToolError::CapabilityDenied {
                    message: format!(
                        "{name} changes state; this client is read-only (orchestration:operate is required)."
                    )
                }),
                "write {name} is refused for a read-only client"
            );
            checked += 1;
        }
        assert_eq!(checked, writes.len(), "every write was checked");
    }

    #[tokio::test]
    async fn plan_mode_callers_are_refused_writes() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let plan = access(
            &WRITER_SCOPES,
            Some(ModeLimit::parse("auto/plan").expect("plan")),
        );
        for name in OWNED {
            if !is_write(name) {
                continue;
            }
            let ctx = ToolContext {
                pool: &pool,
                access: &plan,
                platform: &crate::tools_platform::PlatformState::default(),
                preview_device: &state,
                orchestrator: None,
            };
            let result = call_tool(&ctx, name, &json!({})).await.expect("owned");
            assert_eq!(
                result,
                Err(ToolError::CapabilityDenied {
                    message: format!("{name} changes state; this request is limited to plan mode.")
                }),
                "write {name} is refused in plan mode"
            );
        }
    }

    #[tokio::test]
    async fn unsafe_urls_and_paths_are_refused() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let ctx = ToolContext {
            pool: &pool,
            access: &writer(),
            platform: &crate::tools_platform::PlatformState::default(),
            preview_device: &state,
            orchestrator: None,
        };
        let refused = [
            "javascript:alert(1)",
            "data:text/html,<b>x</b>",
            "file:///etc/passwd",
            "  JavaScript:x",
            "http://exa mple.com",
        ];
        let mut checked = 0_usize;
        for url in refused {
            for name in ["preview_open", "preview_navigate"] {
                let result = call_tool(&ctx, name, &json!({ "tabId": "tab-1", "url": url })).await;
                assert!(
                    matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
                    "{name} with {url} is refused, got {result:?}"
                );
            }
            let result = call_tool(&ctx, "preview_open", &json!({ "url": url })).await;
            assert!(
                matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
                "preview_open with {url} is refused, got {result:?}"
            );
            checked += 1;
        }
        assert_eq!(checked, refused.len(), "every injection case was checked");

        let result = call_tool(
            &ctx,
            "html_preview",
            &json!({ "path": "../../etc/passwd.html" }),
        )
        .await;
        assert_eq!(
            result,
            Some(Err(ToolError::InvalidRequest {
                message: "path must not contain `..` segments.".to_owned()
            })),
            "html_preview escapes are refused"
        );
        let result = call_tool(&ctx, "html_preview", &json!({ "path": "/tmp/notes.txt" })).await;
        assert!(
            matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
            "html_preview refuses a non-HTML path"
        );
    }

    #[tokio::test]
    async fn arguments_are_validated_against_the_golden_schema() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let ctx = ToolContext {
            pool: &pool,
            access: &writer(),
            platform: &crate::tools_platform::PlatformState::default(),
            preview_device: &state,
            orchestrator: None,
        };
        let result = call_tool(&ctx, "preview_open", &json!({ "open": "yes" })).await;
        assert!(
            matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
            "a mistyped field is refused, got {result:?}"
        );
        let result = call_tool(&ctx, "t3_preview_close", &json!({})).await;
        assert!(
            matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
            "a missing required field is refused, got {result:?}"
        );
        let result = call_tool(
            &ctx,
            "preview_resize",
            &json!({ "mode": "freeform", "width": 10 }),
        )
        .await;
        assert!(
            matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
            "a width below the schema minimum is refused, got {result:?}"
        );
        let result = call_tool(
            &ctx,
            "preview_set_appearance",
            &json!({ "colorScheme": "sepia" }),
        )
        .await;
        assert!(
            matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
            "an enum miss is refused, got {result:?}"
        );
        let result = call_tool(
            &ctx,
            "preview_open",
            &json!({
                "target": { "kind": "environment-port", "port": 0 }
            }),
        )
        .await;
        assert!(
            matches!(result, Some(Err(ToolError::InvalidRequest { .. }))),
            "a bad port is refused, got {result:?}"
        );
    }

    #[tokio::test]
    async fn preview_tabs_round_trip() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let ctx = ToolContext {
            pool: &pool,
            access: &writer(),
            platform: &crate::tools_platform::PlatformState::default(),
            preview_device: &state,
            orchestrator: None,
        };
        let opened = call_tool(&ctx, "preview_open", &json!({ "url": "example.com" }))
            .await
            .expect("owned tool")
            .expect("open");
        let tab_id = opened["tabId"].as_str().expect("tab id").to_owned();
        assert!(tab_id.starts_with("tab-"), "tab ids look like tab-<hex>");
        assert_eq!(opened["url"], json!("https://example.com"));
        assert_eq!(opened["visible"], json!(true));

        let status = call_tool(&ctx, "preview_status", &json!({ "tabId": tab_id }))
            .await
            .expect("owned")
            .expect("status");
        assert_eq!(status["tabId"], json!(tab_id), "status names the open tab");
        assert_eq!(status["tabs"].as_array().expect("tabs").len(), 1);

        let listed = call_tool(&ctx, "t3_preview_list", &json!({}))
            .await
            .expect("owned")
            .expect("list");
        assert_eq!(
            listed["sessions"].as_array().expect("sessions").len(),
            1,
            "the list holds the open tab"
        );

        let navigated = call_tool(
            &ctx,
            "preview_navigate",
            &json!({ "tabId": tab_id, "url": "https://t3.dev/app" }),
        )
        .await
        .expect("owned")
        .expect("navigate");
        assert_eq!(navigated["url"], json!("https://t3.dev/app"));

        let resized = call_tool(
            &ctx,
            "preview_resize",
            &json!({ "tabId": tab_id, "mode": "freeform", "width": 390, "height": 844 }),
        )
        .await
        .expect("owned")
        .expect("resize");
        assert_eq!(resized["viewport"], json!({ "width": 390, "height": 844 }));

        let appearance = call_tool(
            &ctx,
            "preview_set_appearance",
            &json!({ "tabId": tab_id, "colorScheme": "dark" }),
        )
        .await
        .expect("owned")
        .expect("appearance");
        assert_eq!(appearance["colorScheme"], json!("dark"));

        let closed = call_tool(&ctx, "t3_preview_close", &json!({ "tabId": tab_id }))
            .await
            .expect("owned")
            .expect("close");
        assert_eq!(closed, json!({ "closed": true }));
        let listed = call_tool(&ctx, "t3_preview_list", &json!({}))
            .await
            .expect("owned")
            .expect("list");
        assert_eq!(
            listed["sessions"],
            json!([]),
            "closing the last tab empties the list"
        );
        let status = call_tool(&ctx, "preview_status", &json!({}))
            .await
            .expect("owned")
            .expect("status");
        assert_eq!(status["tabId"], json!(null), "no tab is open");
    }

    #[tokio::test]
    async fn preview_tabs_are_capped() {
        let state = PreviewDeviceState::default();
        let pool = test_pool().await;
        let ctx = ToolContext {
            pool: &pool,
            access: &writer(),
            platform: &crate::tools_platform::PlatformState::default(),
            preview_device: &state,
            orchestrator: None,
        };
        for index in 0..MAX_TABS {
            let result = call_tool(
                &ctx,
                "preview_open",
                &json!({ "url": format!("t3{index}.dev") }),
            )
            .await
            .expect("owned");
            assert!(result.is_ok(), "tab {index} opens: {result:?}");
        }
        let result = call_tool(&ctx, "preview_open", &json!({ "url": "t3.dev" }))
            .await
            .expect("owned");
        assert!(
            matches!(result, Err(ToolError::InvalidRequest { .. })),
            "the 33rd tab is refused, got {result:?}"
        );
    }

    #[tokio::test]
    async fn live_browser_tools_need_a_browser() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let ctx = ToolContext {
            pool: &pool,
            access: &writer(),
            platform: &crate::tools_platform::PlatformState::default(),
            preview_device: &state,
            orchestrator: None,
        };
        let opened = call_tool(&ctx, "preview_open", &json!({ "url": "https://t3.dev" }))
            .await
            .expect("owned")
            .expect("open");
        let tab_id = opened["tabId"].as_str().expect("tab id");
        let mut checked = 0_usize;
        for name in [
            "preview_snapshot",
            "preview_act",
            "preview_evaluate",
            "preview_wait_for",
            "preview_dialog",
            "preview_recording_start",
            "preview_recording_stop",
        ] {
            let arguments = if name == "preview_act" {
                json!({ "tabId": tab_id, "action": "click" })
            } else if name == "preview_dialog" {
                json!({ "tabId": tab_id, "accept": true })
            } else if name == "preview_evaluate" {
                json!({ "tabId": tab_id, "expression": "1+1" })
            } else {
                json!({ "tabId": tab_id })
            };
            let result = call_tool(&ctx, name, &arguments).await.expect("owned");
            assert_eq!(
                result,
                Err(ToolError::Unavailable {
                    message: NO_LIVE_BROWSER.to_owned()
                }),
                "{name} reports the missing browser"
            );
            checked += 1;
        }
        assert_eq!(checked, 7, "every live-browser tool was checked");

        let result = call_tool(
            &ctx,
            "preview_evaluate",
            &json!({ "tabId": "tab-unknown", "expression": "1+1" }),
        )
        .await
        .expect("owned");
        assert!(
            matches!(result, Err(ToolError::InvalidRequest { .. })),
            "an unknown tab is refused, got {result:?}"
        );
    }

    #[tokio::test]
    async fn device_tools_report_the_missing_runtime() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let ctx = ToolContext {
            pool: &pool,
            access: &writer(),
            platform: &crate::tools_platform::PlatformState::default(),
            preview_device: &state,
            orchestrator: None,
        };
        let listed = call_tool(&ctx, "device_list", &json!({}))
            .await
            .expect("owned")
            .expect("list");
        assert_eq!(
            listed,
            json!({ "hostStatuses": {}, "hosts": [], "devices": [], "open": [] }),
            "no device host is reachable"
        );
        let opened = call_tool(&ctx, "device_open", &json!({}))
            .await
            .expect("owned");
        assert_eq!(
            opened,
            Err(ToolError::Unavailable {
                message: NO_DEVICE_RUNTIME.to_owned()
            })
        );
        let closed = call_tool(&ctx, "device_close", &json!({ "deviceId": "sim:1" }))
            .await
            .expect("owned")
            .expect("close");
        assert_eq!(closed, json!({}), "nothing was closed");
    }

    #[tokio::test]
    async fn html_pages_round_trip() {
        let pool = test_pool().await;
        let state = PreviewDeviceState::default();
        let ctx = ToolContext {
            pool: &pool,
            access: &read_only(),
            platform: &crate::tools_platform::PlatformState::default(),
            preview_device: &state,
            orchestrator: None,
        };
        let previewed = call_tool(
            &ctx,
            "html_preview",
            &json!({ "html": "<h1>Hi</h1>", "width": 390 }),
        )
        .await
        .expect("owned")
        .expect("preview");
        let preview_id = previewed["previewId"].as_str().expect("preview id");
        assert!(
            preview_id.starts_with("html-"),
            "preview ids look like html-<hex>"
        );
        assert_eq!(previewed["width"], json!(390));
        assert_eq!(previewed["screenshot"]["mimeType"], json!("image/png"));

        let render = json!({ "html": "<h1>Hi</h1>", "title": "Hi", "height": 200 });
        let refused = call_tool(&ctx, "html_render", &render).await;
        assert!(
            matches!(refused, Some(Err(ToolError::CapabilityDenied { .. }))),
            "html_render acts as the caller, so a read-only client is refused: {refused:?}"
        );
        let writer = writer();
        let writer_ctx = ToolContext {
            access: &writer,
            ..ctx
        };
        let rendered = call_tool(&writer_ctx, "html_render", &render)
            .await
            .expect("owned")
            .expect("render");
        let attachment_id = rendered["htmlRender"]["attachmentId"]
            .as_str()
            .expect("attachment id");
        assert!(attachment_id.starts_with("html-"), "the render has an id");
        assert_eq!(rendered["htmlRender"]["title"], json!("Hi"));
        assert_eq!(rendered["htmlRender"]["height"], json!(200));

        let both = call_tool(
            &ctx,
            "html_preview",
            &json!({ "html": "<h1>Hi</h1>", "path": "/tmp/page.html" }),
        )
        .await
        .expect("owned");
        assert!(
            matches!(both, Err(ToolError::InvalidRequest { .. })),
            "passing both is refused, got {both:?}"
        );
    }

    #[test]
    fn url_and_path_checks_follow_the_toolkits() {
        assert_eq!(
            checked_preview_url("https://t3.dev/app").as_deref(),
            Ok("https://t3.dev/app")
        );
        assert_eq!(
            checked_preview_url("T3.DEV").as_deref(),
            Ok("https://T3.DEV")
        );
        for refused in [
            "javascript:x",
            "DATA:text/html,x",
            "file:///etc/passwd",
            "  JS:x",
            "http://a b",
        ] {
            assert!(
                checked_preview_url(refused).is_err(),
                "{refused} is refused"
            );
        }
        assert_eq!(
            checked_preview_url("[::1]:5173/app").as_deref(),
            Ok("http://[::1]:5173/app")
        );
        assert_eq!(
            checked_preview_url("localhost:5173").as_deref(),
            Ok("http://localhost:5173")
        );
        for refused in [
            "http://:80/",
            "https://:443",
            "[::1]evil.example",
            "https://t3.dev/a\u{85}b",
            "https://t3.dev/a\u{2028}b",
            "https://user@t3.dev/",
        ] {
            assert!(
                checked_preview_url(refused).is_err(),
                "{refused} is refused"
            );
        }
        assert!(checked_preview_path("/tmp/a\u{85}b.html").is_err());
        assert!(checked_preview_path("/tmp/Page.HTML").is_ok());
        assert!(checked_preview_path("../../etc/passwd.html").is_err());
        assert!(checked_preview_path("C:\\tmp\\..\\x.html").is_err());
        assert!(checked_preview_path("/tmp/page.htm").is_ok());
        assert!(checked_preview_path("/tmp/page.txt").is_err());
    }
}
