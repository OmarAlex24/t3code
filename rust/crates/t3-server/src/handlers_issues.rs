//! `issues.*` RPCs backed by GitHub's issue REST/GraphQL APIs and SQLite thread links. Issue
//! templates are read from the project's canonical `.github/ISSUE_TEMPLATE` directory with symlink
//! rejection, a per-file size cap, and a file-count cap; no user-controlled path segment is ever
//! joined into that location.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::ServerContext;
use crate::handlers_source_control::{
    ForgeError, ProjectContext, actor, encode_segment, forge_graphql, forge_request, forge_state,
    in_forge_scope, iso_now, issue_operation_error, labels, require_project, validate_host,
    validate_repository,
};

const MAX_TEMPLATE_BYTES: u64 = 256 * 1024;
const MAX_TEMPLATE_ENTRIES: usize = 200;
const MAX_TEMPLATES: usize = 50;

fn err(op: &str, detail: impl Into<String>) -> RpcFailure {
    issue_operation_error(op, &ForgeError::new(op, detail))
}
fn not_found(op: &str) -> RpcFailure {
    crate::handlers_source_control::operation_failure(
        "IssueOperationError",
        op,
        "The issue was not found.",
        Some("not-found"),
    )
}
fn ferr(op: &str, e: ForgeError) -> RpcFailure {
    let mut e = e;
    e.operation = op.into();
    issue_operation_error(op, &e)
}
fn sqlerr(op: &str, e: impl std::fmt::Display) -> RpcFailure {
    err(op, format!("The local issue store could not be used: {e}"))
}
fn text(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}
fn req_text(v: &Value, k: &str, op: &str) -> Result<String, RpcFailure> {
    text(v, k)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| err(op, format!("The {k} is invalid.")))
}
fn repo_path(repo: &str, suffix: &str) -> String {
    let mut x = repo.split('/');
    format!(
        "/repos/{}/{}{}",
        encode_segment(x.next().unwrap_or_default()),
        encode_segment(x.next().unwrap_or_default()),
        suffix
    )
}
fn owner_name(repository: &str) -> (String, String) {
    let mut parts = repository.split('/');
    (
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    )
}
/// `IssueTrackerKind`: lower-case kebab, at most 64 characters.
fn tracker_kind(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|kind| {
        kind.len() <= 64
            && kind.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && kind
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}
async fn project(
    ctx: &Arc<ServerContext>,
    v: &Value,
    op: &str,
) -> Result<ProjectContext, RpcFailure> {
    if v.get("tracker").and_then(Value::as_str) != Some("github") {
        // `tracker` is optional on the wire: absent, never `null`, when it is not a tracker kind.
        let mut fields = json!({"reason":"tracker-unsupported"});
        if let Some(kind) = tracker_kind(v.get("tracker")) {
            fields["tracker"] = json!(kind);
        }
        return Err(crate::handlers_source_control::tagged_failure(
            "IssueUnavailableError",
            fields,
        ));
    }
    let scope = req_text(v, "scope", op)?;
    validate_repository(&scope).map_err(|e| ferr(op, e))?;
    require_project(
        ctx,
        &req_text(v, "projectId", op)?,
        text(v, "host").as_deref(),
        &scope,
        "IssueOperationError",
    )
    .await
}
fn key(v: &Value) -> Result<u64, RpcFailure> {
    req_text(v, "key", "reference")?
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && *n <= 2_147_483_647)
        .ok_or_else(|| err("reference", "The issue key is invalid."))
}
fn caps() -> Value {
    json!({"create":true,"edit":true,"comment":true,"labels":true,"assignees":true,"reactions":true,"templates":true,"linkedPullRequests":true,"events":true,"search":true,"internalComments":false})
}
fn perms() -> Value {
    json!({"setState":true,"comment":true,"edit":true,"labels":true,"assignees":true})
}

/// GitHub's issue states as `GitHubIssueTracker` names them (`ISSUE_STATES`).
fn issue_states() -> Value {
    json!([
        {"category":"open","name":"Open"},
        {"category":"closed","name":"Completed","closeReason":"completed"},
        {"category":"closed","name":"Not planned","closeReason":"not-planned"},
        {"category":"closed","name":"Duplicate","closeReason":"duplicate"},
    ])
}
/// A REST issue's state in the tracker's own words; GitHub's `not_planned` reads `not-planned`.
fn state(issue: &Value) -> Value {
    if issue.get("state").and_then(Value::as_str) != Some("closed") {
        return json!({"category":"open","name":"Open"});
    }
    match issue
        .get("state_reason")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("not_planned") => {
            json!({"category":"closed","name":"Not planned","closeReason":"not-planned"})
        }
        Some("duplicate") => {
            json!({"category":"closed","name":"Duplicate","closeReason":"duplicate"})
        }
        _ => json!({"category":"closed","name":"Completed","closeReason":"completed"}),
    }
}

fn actors(v: Option<&Value>) -> Vec<Value> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|u| actor(Some(u)))
        .filter(|a| !a.is_null())
        .collect()
}
fn summary(p: &ProjectContext, issue: &Value) -> Value {
    let n = issue.get("number").and_then(Value::as_u64).unwrap_or(0);
    let url = issue
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .map_or_else(
            || format!("https://{}/{}/issues/{n}", p.host, p.repository),
            str::to_owned,
        );
    json!({"tracker":"github","host":p.host,"scope":p.repository,"key":n.to_string(),"displayKey":format!("#{n}"),"title":issue.get("title").cloned().unwrap_or_else(||json!("Issue")),"url":url,"author":actor(issue.get("user")),"state":state(issue),"createdAt":issue.get("created_at").cloned().unwrap_or_else(||json!(iso_now())),"updatedAt":issue.get("updated_at").cloned().unwrap_or_else(||json!(iso_now())),"closedAt":issue.get("closed_at").cloned().unwrap_or(Value::Null),"assignees":actors(issue.get("assignees")),"labels":labels(issue.get("labels")),"commentCount":issue.get("comments").and_then(Value::as_u64).unwrap_or(0)})
}
/// Reads issue `n`. REST issue endpoints also answer for pull requests, so one that carries
/// `pull_request` is refused: `issues.*` must never read or write a pull request.
async fn verified_issue(p: &ProjectContext, n: u64, op: &str) -> Result<Value, RpcFailure> {
    let issue = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, &format!("/issues/{n}")),
        &[],
        None,
        op,
    )
    .await
    .map(|r| r.body)
    .map_err(|e| ferr(op, e))?;
    if issue.get("pull_request").is_some_and(|pr| !pr.is_null()) {
        return Err(not_found(op));
    }
    Ok(issue)
}
async fn viewer(host: &str) -> Option<String> {
    forge_request("GET", host, "/user", &[], None, "viewer")
        .await
        .ok()
        .and_then(|r| text(&r.body, "login"))
}
/// A REST issue comment. Its id is the GraphQL node id, which `issues.react` addresses.
fn comment(c: &Value) -> Option<Value> {
    let id = c
        .get("node_id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?;
    Some(
        json!({"id":id,"author":actor(c.get("user")),"body":c.get("body").and_then(Value::as_str).unwrap_or_default(),"createdAt":c.get("created_at").cloned().filter(|at|!at.is_null()).unwrap_or_else(||json!(iso_now())),"url":c.get("html_url").cloned().unwrap_or(Value::Null)}),
    )
}
/// Lower case, so a scope keeps its cursor whichever project's spelling is read.
fn list_key(p: &ProjectContext) -> String {
    format!("{} {}", p.host, p.repository.to_ascii_lowercase())
}

#[allow(clippy::too_many_lines)]
async fn list(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let state = input.get("state").and_then(Value::as_str).unwrap_or("open");
    if !matches!(state, "all" | "open" | "closed") {
        return Err(err("list", "The issue state is invalid."));
    }
    let involvement = input
        .get("involvement")
        .and_then(Value::as_str)
        .unwrap_or("all");
    let involvement_param = match involvement {
        "all" => None,
        "assigned" => Some("assignee"),
        "authored" => Some("creator"),
        "mentioned" => Some("mentioned"),
        _ => return Err(err("list", "The issue involvement is invalid.")),
    };
    let sort = input
        .get("sort")
        .and_then(Value::as_str)
        .unwrap_or("updated");
    if !matches!(sort, "updated" | "created") {
        return Err(err("list", "The issue sort is invalid."));
    }
    let sort_key = if sort == "created" {
        "createdAt"
    } else {
        "updatedAt"
    };
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200);
    let per_page = limit.min(100);
    let label_names = string_array(&input, "labels", 20)?;
    let mut projects = crate::handlers_source_control::resolve_projects(&ctx).await?;
    if let Some(id) = text(&input, "projectId") {
        projects.retain(|p| p.id == id);
    }
    if let Some(xs) = input.get("excludeProjectIds").and_then(Value::as_array) {
        let excluded = xs.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>();
        projects.retain(|p| !excluded.contains(p.id.as_str()));
    }
    if let Some(host) = text(&input, "host") {
        let host = validate_host(&host).map_err(|e| ferr("list", e))?;
        projects.retain(|p| p.host == host);
    }
    // A continuation reads only the scopes it names, one slice each.
    let cursors = input
        .get("cursors")
        .and_then(Value::as_object)
        .filter(|cursors| !cursors.is_empty());
    if let Some(cursors) = cursors {
        projects.retain(|p| cursors.contains_key(&list_key(p)));
    }
    let mut entries = vec![];
    let mut errors = vec![];
    let mut viewers = Map::new();
    let mut next = Map::new();
    let mut scopes = vec![];
    for p in projects.iter().take(100) {
        if !viewers.contains_key(&p.host)
            && let Some(v) = viewer(&p.host).await
        {
            viewers.insert(p.host.clone(), json!(v));
        }
        scopes
            .push(json!({"projectId":p.id,"tracker":"github","host":p.host,"scope":p.repository}));
        let key = list_key(p);
        let page = cursors
            .and_then(|c| c.get(&key))
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1)
            .max(1);
        let mut query = vec![
            ("state", state.to_owned()),
            ("per_page", per_page.to_string()),
            ("page", page.to_string()),
            ("sort", sort.to_owned()),
            ("direction", "desc".into()),
        ];
        if !label_names.is_empty() {
            query.push(("labels", label_names.join(",")));
        }
        if let Some(assignee) = text(&input, "assignee") {
            query.push(("assignee", assignee));
        }
        if let Some(param) = involvement_param {
            let Some(login) = viewers.get(&p.host).and_then(Value::as_str) else {
                errors.push(json!({"projectId":p.id,"projectTitle":p.title,"message":"The signed-in account on this host could not be read."}));
                continue;
            };
            query.retain(|(name, _)| *name != param);
            query.push((param, login.to_owned()));
        }
        match forge_request(
            "GET",
            &p.host,
            &repo_path(&p.repository, "/issues"),
            &query,
            None,
            "list",
        )
        .await
        {
            Ok(r) => {
                let q = text(&input, "query").map(|q| q.to_ascii_lowercase());
                let rows = r.body.as_array().cloned().unwrap_or_default();
                // Whether more pages exist is decided by the raw page, before pull requests and
                // the text filter narrow it.
                if rows.len() as u64 >= per_page {
                    next.insert(key, json!((page + 1).to_string()));
                }
                entries.extend(
                    rows.iter()
                        .filter(|i| {
                            i.get("pull_request").is_none()
                                && q.as_ref().is_none_or(|q| {
                                    i.get("title")
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_ascii_lowercase()
                                        .contains(q)
                                })
                        })
                        .map(|i| {
                            let mut x = summary(p, i);
                            x["projectId"] = json!(p.id);
                            x["projectTitle"] = json!(p.title);
                            x
                        }),
                );
            }
            Err(e) => {
                errors.push(json!({"projectId":p.id,"projectTitle":p.title,"message":e.message()}));
            }
        }
    }
    entries.sort_by(|a, b| {
        b.get(sort_key)
            .and_then(Value::as_str)
            .cmp(&a.get(sort_key).and_then(Value::as_str))
    });
    let mut hosts: BTreeMap<String, usize> = BTreeMap::new();
    for p in &projects {
        *hosts.entry(p.host.clone()).or_default() += 1;
    }
    let trackers = hosts.into_iter().map(|(host, count)| json!({"tracker":"github","host":host,"projectCount":count,"capabilities":caps(),"configured":viewers.contains_key(&host),"detail":Value::Null})).collect::<Vec<_>>();
    Ok(
        json!({"viewers":viewers,"trackers":trackers,"entries":entries,"errors":errors,"nextCursors":next,"scopes":scopes}),
    )
}

async fn detail(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "detail").await?;
    let n = key(&input)?;
    let issue = verified_issue(&p, n, "detail").await?;
    let comments_r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, &format!("/issues/{n}/comments")),
        &[("per_page", "100".into())],
        None,
        "detail",
    )
    .await
    .map_err(|e| ferr("detail", e))?;
    let comments = comments_r
        .body
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(comment)
        .collect::<Vec<_>>();
    let v = viewer(&p.host).await;
    let mut out = summary(&p, &issue);
    out["projectId"] = json!(p.id);
    out["projectTitle"] = json!(p.title);
    out["writable"] = json!(true);
    out["capabilities"] = caps();
    out["viewerPermissions"] = perms();
    out["states"] = issue_states();
    out["viewer"] = v.map_or(Value::Null, Value::String);
    out["body"] = json!(
        issue
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
    );
    out["comments"] = json!(comments);
    out["commentsCursor"] = Value::Null;
    out["events"] = json!([]);
    out["linkedPullRequests"] = json!([]);
    Ok(out)
}
async fn comments(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "comments").await?;
    let n = key(&input)?;
    let page = req_text(&input, "cursor", "comments")?
        .parse::<u64>()
        .unwrap_or(1)
        .max(1);
    let r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, &format!("/issues/{n}/comments")),
        &[("per_page", "100".into()), ("page", page.to_string())],
        None,
        "comments",
    )
    .await
    .map_err(|e| ferr("comments", e))?;
    let rows = r.body.as_array().cloned().unwrap_or_default();
    let next = if rows.len() == 100 {
        json!((page + 1).to_string())
    } else {
        Value::Null
    };
    Ok(json!({"comments":rows.iter().filter_map(comment).collect::<Vec<_>>(),"nextCursor":next}))
}

fn clean_list(raw: &str) -> Vec<String> {
    raw.trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_owned())
        .filter(|s| !s.is_empty() && s.len() <= 200 && !s.starts_with('-'))
        .collect()
}

/// Reads one regular file inside `dir`: never through a link, never outside the canonical
/// directory, and never more than [`MAX_TEMPLATE_BYTES`] however large the file claims to be.
fn read_contained_file(dir: &Path, path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_TEMPLATE_BYTES {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    if !canonical.starts_with(dir) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&canonical)
        .ok()?
        .take(MAX_TEMPLATE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_TEMPLATE_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn parse_template(name: &str, text: &str) -> Option<Value> {
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    let mut body = text;
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        for line in rest[..end].lines() {
            if let Some((k, v)) = line.split_once(':') {
                fields.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        body = rest[end + 4..]
            .strip_prefix('\n')
            .unwrap_or(&rest[end + 4..]);
    }
    let display = fields.get("name").cloned().unwrap_or_else(|| {
        name.trim_end_matches(".md")
            .trim_end_matches(".markdown")
            .to_owned()
    });
    if display.trim().is_empty() {
        return None;
    }
    Some(
        json!({"key":name,"name":display,"about":fields.get("about").or_else(||fields.get("description")).cloned().unwrap_or_default(),"title":fields.get("title").cloned().unwrap_or_default(),"body":body,"labels":fields.get("labels").map(|s|clean_list(s)).unwrap_or_default(),"assignees":fields.get("assignees").map(|s|clean_list(s)).unwrap_or_default()}),
    )
}

/// The local templates, `Ok(None)` when the repository has no template directory at all, or an
/// error when the directory exists but is a link or escapes the project. Blocking: run it off the
/// async runtime.
fn templates_from_root(root: &str) -> Result<Option<Value>, String> {
    let canonical =
        std::fs::canonicalize(root).map_err(|_| "The project folder does not exist.".to_owned())?;
    if !canonical.is_dir() {
        return Err("The project folder is not a directory.".to_owned());
    }
    let dir = canonical.join(".github").join("ISSUE_TEMPLATE");
    // Both components must be real directories, never symlinks. Canonicalizing the final directory
    // and requiring it to remain beneath the canonical project root is the confinement invariant.
    for probe in [canonical.join(".github"), dir.clone()] {
        match std::fs::symlink_metadata(&probe) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err("The issue template path must not use symlinks.".to_owned());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("The issue template directory could not be read.".to_owned()),
        }
    }
    let dir = std::fs::canonicalize(&dir)
        .map_err(|_| "The issue template directory is invalid.".to_owned())?;
    if !dir.starts_with(&canonical) {
        return Err("The issue template directory escapes the project.".to_owned());
    }
    let mut out = vec![];
    let mut blank = true;
    let entries = std::fs::read_dir(&dir)
        .map_err(|_| "The issue template directory could not be read.".to_owned())?;
    for entry in entries.take(MAX_TEMPLATE_ENTRIES) {
        let entry =
            entry.map_err(|_| "The issue template directory could not be read.".to_owned())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name.contains('/') || name.contains('\\') {
            continue;
        }
        if name.eq_ignore_ascii_case("config.yml") || name.eq_ignore_ascii_case("config.yaml") {
            if read_contained_file(&dir, &entry.path()).is_some_and(|text| {
                text.lines()
                    .any(|line| line.trim() == "blank_issues_enabled: false")
            }) {
                blank = false;
            }
            continue;
        }
        let extension = Path::new(&name)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        if !matches!(
            extension.as_deref(),
            Some("md" | "markdown" | "yml" | "yaml")
        ) || out.len() >= MAX_TEMPLATES
        {
            continue;
        }
        if let Some(template) =
            read_contained_file(&dir, &entry.path()).and_then(|text| parse_template(&name, &text))
        {
            out.push(template);
        }
    }
    Ok(Some(json!({"templates":out,"blankIssuesEnabled":blank})))
}

const TEMPLATES_QUERY: &str = r"query($owner:String!,$name:String!){repository(owner:$owner,name:$name){issueTemplates{name about title body labels(first:20){nodes{name}} assignees(first:20){nodes{login}}}}}";

/// Templates GitHub itself reports, for a checkout without a template directory. Any failure reads
/// as none: a repository without templates is the common case, not an error.
async fn forge_templates(p: &ProjectContext) -> Value {
    let (owner, name) = owner_name(&p.repository);
    let names = |list: Option<&Value>, field: &str| {
        list.and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|node| node.get(field).and_then(Value::as_str))
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let templates = forge_graphql(
        &p.host,
        TEMPLATES_QUERY,
        json!({"owner":owner,"name":name}),
        "templates",
    )
    .await
    .ok()
    .and_then(|data| data.pointer("/repository/issueTemplates").cloned())
    .and_then(|list| list.as_array().cloned())
    .unwrap_or_default()
    .iter()
    .take(MAX_TEMPLATES)
    .filter_map(|template| {
        let display = template
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.trim().is_empty())?;
        Some(json!({
            "key": display,
            "name": display,
            "about": template.get("about").and_then(Value::as_str).unwrap_or_default(),
            "title": template.get("title").and_then(Value::as_str).unwrap_or_default(),
            "body": template.get("body").and_then(Value::as_str).unwrap_or_default(),
            "labels": names(template.pointer("/labels/nodes"), "name"),
            "assignees": names(template.pointer("/assignees/nodes"), "login"),
        }))
    })
    .collect::<Vec<_>>();
    json!({"templates":templates,"blankIssuesEnabled":true})
}

async fn templates(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "templates").await?;
    let root = p.workspace_root.clone();
    let local = tokio::task::spawn_blocking(move || templates_from_root(&root))
        .await
        .map_err(|_| err("templates", "The issue templates could not be read."))?
        .map_err(|detail| err("templates", detail))?;
    match local {
        Some(local) => Ok(local),
        None => Ok(forge_templates(&p).await),
    }
}
async fn candidates(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "candidates").await?;
    let labels_r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, "/labels"),
        &[("per_page", "100".into())],
        None,
        "candidates",
    )
    .await
    .map_err(|e| ferr("candidates", e))?;
    let people_r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, "/collaborators"),
        &[("per_page", "100".into())],
        None,
        "candidates",
    )
    .await
    .map_err(|e| ferr("candidates", e))?;
    let query = text(&input, "query").map(|q| q.to_ascii_lowercase());
    let labels_out = labels_r.body.as_array().into_iter().flatten().filter_map(|l| {
        let name = l.get("name").and_then(Value::as_str)?;
        Some(json!({"name":name,"color":l.get("color").cloned().unwrap_or(Value::Null),"description":l.get("description").cloned().unwrap_or(Value::Null)}))
    }).collect::<Vec<_>>();
    let assignees = people_r.body.as_array().into_iter().flatten().filter_map(|u| {
        let login = u.get("login").and_then(Value::as_str)?;
        if query.as_ref().is_some_and(|q| !login.to_ascii_lowercase().contains(q)) {
            return None;
        }
        Some(json!({"login":login,"name":u.get("name").cloned().unwrap_or(Value::Null),"avatarUrl":u.get("avatar_url").cloned().unwrap_or(Value::Null),"isBot":u.get("type").and_then(Value::as_str)==Some("Bot"),"id":login}))
    }).collect::<Vec<_>>();
    Ok(json!({"labels":labels_out,"assignees":assignees,"assigneeSearch":true,"truncated":false}))
}

fn string_array(input: &Value, key: &str, max: usize) -> Result<Vec<String>, RpcFailure> {
    let xs = input
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if xs.len() > max
        || xs
            .iter()
            .any(|x| x.trim().is_empty() || x.len() > 320 || x.starts_with('-'))
    {
        return Err(err(key, "A list value is invalid."));
    }
    Ok(xs)
}
async fn create(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "create").await?;
    let title = req_text(&input, "title", "create")?;
    if title.len() > 1024 {
        return Err(err("create", "The title is too long."));
    }
    let body = input
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if body.len() > 65_536 {
        return Err(err("create", "The body is too long."));
    }
    let payload = json!({"title":title,"body":body,"labels":string_array(&input,"labels",50)?,"assignees":string_array(&input,"assignees",25)?});
    let r = forge_request(
        "POST",
        &p.host,
        &repo_path(&p.repository, "/issues"),
        &[],
        Some(payload),
        "create",
    )
    .await
    .map_err(|e| ferr("create", e))?;
    let n = r.body.get("number").and_then(Value::as_u64).unwrap_or(0);
    let url = r
        .body
        .get("html_url")
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .map_or_else(
            || format!("https://{}/{}/issues/{n}", p.host, p.repository),
            str::to_owned,
        );
    Ok(json!({"key":n.to_string(),"displayKey":format!("#{n}"),"url":url}))
}
async fn issue_comment(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "comment").await?;
    let body = input
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if body.trim().is_empty() || body.len() > 65_536 {
        return Err(err("comment", "The comment body is invalid."));
    }
    if input.get("audience").and_then(Value::as_str) == Some("internal") {
        return Err(err("comment", "GitHub has no internal issue comments."));
    }
    let n = key(&input)?;
    verified_issue(&p, n, "comment").await?;
    forge_request(
        "POST",
        &p.host,
        &repo_path(&p.repository, &format!("/issues/{n}/comments")),
        &[],
        Some(json!({"body":body})),
        "comment",
    )
    .await
    .map_err(|e| ferr("comment", e))?;
    Ok(Value::Null)
}
async fn update(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "update").await?;
    let mut payload = Map::new();
    if let Some(t) = text(&input, "title") {
        if t.trim().is_empty() || t.len() > 1024 {
            return Err(err("update", "The title is invalid."));
        }
        payload.insert("title".into(), json!(t));
    }
    if let Some(b) = input.get("body").and_then(Value::as_str) {
        if b.len() > 65_536 {
            return Err(err("update", "The body is too long."));
        }
        payload.insert("body".into(), json!(b));
    }
    if input.get("labels").is_some() {
        payload.insert("labels".into(), json!(string_array(&input, "labels", 50)?));
    }
    if input.get("assignees").is_some() {
        payload.insert(
            "assignees".into(),
            json!(string_array(&input, "assignees", 25)?),
        );
    }
    if payload.is_empty() {
        return Err(err("update", "Nothing is present to update."));
    }
    let n = key(&input)?;
    verified_issue(&p, n, "update").await?;
    forge_request(
        "PATCH",
        &p.host,
        &repo_path(&p.repository, &format!("/issues/{n}")),
        &[],
        Some(Value::Object(payload)),
        "update",
    )
    .await
    .map_err(|e| ferr("update", e))?;
    Ok(Value::Null)
}

/// The REST `(state, state_reason)` for a state named as `IssueDetail.states` names it, plus the
/// lower-case `open`/`closed` older clients send.
fn requested_state(name: &str) -> Option<(&'static str, Option<&'static str>)> {
    match name.trim() {
        "Open" | "open" => Some(("open", None)),
        "Completed" => Some(("closed", Some("completed"))),
        "Not planned" => Some(("closed", Some("not_planned"))),
        "Duplicate" => Some(("closed", Some("duplicate"))),
        "closed" => Some(("closed", None)),
        _ => None,
    }
}
async fn set_state(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "setState").await?;
    let wanted = req_text(&input, "state", "setState")?;
    let (state, reason) = requested_state(&wanted).ok_or_else(|| {
        err(
            "setState",
            format!("A GitHub issue has no \"{}\" state.", wanted.trim()),
        )
    })?;
    let n = key(&input)?;
    let issue = verified_issue(&p, n, "setState").await?;
    // GitHub ignores `state_reason` unless the state changes, and would answer with success.
    let current_reason = issue
        .get("state_reason")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    if let Some(reason) = reason
        && issue.get("state").and_then(Value::as_str) == Some("closed")
        && current_reason.as_deref() != Some(reason)
    {
        return Err(err(
            "setState",
            "GitHub cannot change why a closed issue was closed. Reopen it, then close it again.",
        ));
    }
    let mut payload = json!({"state":state});
    if let Some(reason) = reason {
        payload["state_reason"] = json!(reason);
    }
    forge_request(
        "PATCH",
        &p.host,
        &repo_path(&p.repository, &format!("/issues/{n}")),
        &[],
        Some(payload),
        "setState",
    )
    .await
    .map_err(|e| ferr("setState", e))?;
    Ok(Value::Null)
}

const ISSUE_NODE_QUERY: &str = r"query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){issue(number:$number){id}}}";
const ISSUE_COMMENT_SCOPE_QUERY: &str = r"query($owner:String!,$name:String!,$number:Int!,$commentId:ID!){repository(owner:$owner,name:$name){issue(number:$number){id}} node(id:$commentId){__typename ... on IssueComment{issue{id}}}}";

/// The reaction subject, proven to be this issue or a comment on it: node ids are global, and
/// GitHub's `issue(number:)` is null for a pull request.
async fn reaction_subject(
    p: &ProjectContext,
    n: u64,
    given: Option<String>,
) -> Result<String, RpcFailure> {
    let (owner, name) = owner_name(&p.repository);
    let Some(comment_id) = given else {
        let data = forge_graphql(
            &p.host,
            ISSUE_NODE_QUERY,
            json!({"owner":owner,"name":name,"number":n}),
            "react",
        )
        .await
        .map_err(|e| ferr("react", e))?;
        return data
            .pointer("/repository/issue/id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| not_found("react"));
    };
    let data = forge_graphql(
        &p.host,
        ISSUE_COMMENT_SCOPE_QUERY,
        json!({"owner":owner,"name":name,"number":n,"commentId":comment_id}),
        "react",
    )
    .await
    .map_err(|e| ferr("react", e))?;
    let expected = data.pointer("/repository/issue/id").and_then(Value::as_str);
    let node = data.get("node").unwrap_or(&Value::Null);
    let actual = node.pointer("/issue/id").and_then(Value::as_str);
    if node.get("__typename").and_then(Value::as_str) == Some("IssueComment")
        && expected.is_some()
        && expected == actual
    {
        Ok(comment_id)
    } else {
        Err(err(
            "react",
            "The comment does not belong to the selected issue.",
        ))
    }
}
async fn react(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input, "react").await?;
    let mapped = match input
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "thumbs-up" => "THUMBS_UP",
        "thumbs-down" => "THUMBS_DOWN",
        "laugh" => "LAUGH",
        "hooray" => "HOORAY",
        "confused" => "CONFUSED",
        "heart" => "HEART",
        "rocket" => "ROCKET",
        "eyes" => "EYES",
        _ => return Err(err("react", "The reaction is invalid.")),
    };
    let subject = reaction_subject(&p, key(&input)?, text(&input, "subjectId")).await?;
    let mutation = if input
        .get("reacted")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "addReaction"
    } else {
        "removeReaction"
    };
    let q = format!(
        "mutation($subjectId:ID!,$content:ReactionContent!){{{mutation}(input:{{subjectId:$subjectId,content:$content}}){{clientMutationId}}}}"
    );
    forge_graphql(
        &p.host,
        &q,
        json!({"subjectId":subject,"content":mapped}),
        "react",
    )
    .await
    .map_err(|e| ferr("react", e))?;
    Ok(Value::Null)
}
async fn linked_threads(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let tracker = req_text(&input, "tracker", "linkedThreads")?;
    let host = req_text(&input, "host", "linkedThreads")?;
    let scope = req_text(&input, "scope", "linkedThreads")?;
    let issue_key = req_text(&input, "key", "linkedThreads")?;
    let rows = ctx.pool.read(|conn| {
        let mut st=conn.prepare("SELECT thread_id,project_id,title,archived_at,payload_json,updated_at FROM orchestration_v2_projection_threads WHERE deleted_at IS NULL ORDER BY updated_at DESC, thread_id ASC")?;
        Ok(st.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,String>(4)?)))?.collect::<Result<Vec<_>,rusqlite::Error>>()?)
    }).await.map_err(|e|sqlerr("linkedThreads",e))?;
    let out=rows.into_iter().filter_map(|(id,pid,title,archived,payload)|{
        let value=serde_json::from_str::<Value>(&payload).ok()?;
        if value.pointer("/lineage/sideChat").and_then(Value::as_bool)==Some(true){return None}
        let linked=value.get("issues").and_then(Value::as_array)?.iter().any(|l|l.get("tracker").and_then(Value::as_str)==Some(tracker.as_str())&&l.get("host").and_then(Value::as_str).is_some_and(|h|h.trim().eq_ignore_ascii_case(host.trim()))&&l.get("scope").and_then(Value::as_str).is_some_and(|s|s.trim().eq_ignore_ascii_case(scope.trim()))&&l.get("key").and_then(Value::as_str).is_some_and(|k|k.trim()==issue_key.trim()));
        if !linked{return None}
        let settled=value.get("settledAt").is_some_and(|v|!v.is_null())||value.get("settledOverride").and_then(Value::as_str)==Some("settled");
        Some(json!({"id":id,"projectId":pid,"title":title,"archivedAt":archived,"settled":settled}))
    }).collect::<Vec<_>>();
    Ok(json!({"threads":out}))
}

macro_rules! unary {
    ($router:ident,$ctx:ident,$method:literal,$fun:path) => {{
        let ctx = Arc::clone(&$ctx);
        $router = $router.typed_unary($method, move |_c, payload: Value| {
            let ctx = Arc::clone(&ctx);
            let state = forge_state(&ctx);
            in_forge_scope(state, $fun(ctx, payload))
        });
    }};
}
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let mut router = router;
    unary!(router, ctx, "issues.list", list);
    unary!(router, ctx, "issues.detail", detail);
    unary!(router, ctx, "issues.comments", comments);
    unary!(router, ctx, "issues.templates", templates);
    unary!(router, ctx, "issues.candidates", candidates);
    unary!(router, ctx, "issues.create", create);
    unary!(router, ctx, "issues.comment", issue_comment);
    unary!(router, ctx, "issues.update", update);
    unary!(router, ctx, "issues.setState", set_state);
    unary!(router, ctx, "issues.react", react);
    unary!(router, ctx, "issues.linkedThreads", linked_threads);
    router
}
