//! `pullRequests.*` RPCs backed by the live GitHub API, SQLite link/viewed-file/review-guide
//! tables, and server-local refresh streams. Input is decoded as JSON and validated here so the
//! adapter can share validation and sanitation logic across the unusually broad RPC surface.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use base64::Engine as _;
use futures_util::{StreamExt as _, stream};
use serde_json::{Map, Value, json};
use t3_rpc::server::{RpcFailure, RpcRouter};
use tokio::sync::broadcast;

use crate::handlers::ServerContext;
use crate::handlers_source_control::{
    ForgeError, ProjectContext, actor, encode_segment, forge_graphql, forge_request, forge_state,
    in_forge_scope, iso_now, labels, mergeability, pr_state, pull_operation_error, require_project,
    validate_host, validate_repository,
};

const CHANGE_TYPES: [&str; 5] = ["change", "rename-pure", "rename-changed", "new", "deleted"];

fn owner_name(repository: &str) -> (String, String) {
    let mut parts = repository.split('/');
    (
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    )
}

/// The REST `html_url`, or the canonical web URL when the forge omitted it (the contract requires
/// a non-empty string).
fn pr_url(project: &ProjectContext, pr: &Value, number: u64) -> Value {
    pr.get("html_url")
        .and_then(Value::as_str)
        .filter(|url| !url.trim().is_empty())
        .map_or_else(
            || {
                json!(format!(
                    "https://{}/{}/pull/{number}",
                    project.host, project.repository
                ))
            },
            |url| json!(url),
        )
}

const SUBJECT_QUERY: &str = r"query($owner:String!,$name:String!,$number:Int!,$subjectId:ID!){repository(owner:$owner,name:$name){pullRequest(number:$number){id}} node(id:$subjectId){id ... on IssueComment{pullRequest{id}} ... on PullRequestReviewComment{reviewCommentPullRequest:pullRequest{id}} ... on PullRequestReview{reviewPullRequest:pullRequest{id}} ... on PullRequestReviewThread{threadPullRequest:pullRequest{id}}}}";

/// GraphQL node ids are global: before a subject is read or written, prove it belongs to the
/// pull request the caller's validated project reference names.
async fn require_subject(
    project: &ProjectContext,
    number: u64,
    subject: &str,
    operation: &str,
) -> Result<(), RpcFailure> {
    let (owner, name) = owner_name(&project.repository);
    let data = forge_graphql(
        &project.host,
        SUBJECT_QUERY,
        json!({"owner":owner,"name":name,"number":number,"subjectId":subject}),
        operation,
    )
    .await
    .map_err(|e| forge(operation, e))?;
    let expected = data
        .pointer("/repository/pullRequest/id")
        .and_then(Value::as_str);
    let node = data.get("node").unwrap_or(&Value::Null);
    let actual = [
        "pullRequest",
        "reviewCommentPullRequest",
        "reviewPullRequest",
        "threadPullRequest",
    ]
    .iter()
    .find_map(|key| node.get(*key)?.get("id")?.as_str());
    match (expected, actual) {
        (Some(expected), Some(actual)) if expected == actual => Ok(()),
        _ => Err(err(
            operation,
            "The named subject did not belong to the named pull request.",
        )),
    }
}

fn err(operation: &str, detail: impl Into<String>) -> RpcFailure {
    pull_operation_error(operation, &ForgeError::new(operation, detail))
}
fn forge(operation: &str, error: ForgeError) -> RpcFailure {
    let mut error = error;
    operation.clone_into(&mut error.operation);
    pull_operation_error(operation, &error)
}
fn sqlerr(operation: &str, error: impl std::fmt::Display) -> RpcFailure {
    err(
        operation,
        format!("The local pull-request store could not be used: {error}"),
    )
}
fn repo_path(repository: &str, suffix: &str) -> String {
    let mut p = repository.split('/');
    format!(
        "/repos/{}/{}{}",
        encode_segment(p.next().unwrap_or_default()),
        encode_segment(p.next().unwrap_or_default()),
        suffix
    )
}
fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}
fn opt_text(v: &Value, key: &str) -> Option<String> {
    text(v, key).filter(|s| !s.trim().is_empty())
}
fn number(v: &Value) -> Result<u64, RpcFailure> {
    v.get("number")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or_else(|| err("reference", "The pull-request number is invalid."))
}
async fn project(ctx: &Arc<ServerContext>, v: &Value) -> Result<ProjectContext, RpcFailure> {
    let project_id =
        opt_text(v, "projectId").ok_or_else(|| err("reference", "The project id is invalid."))?;
    let repository =
        opt_text(v, "repository").ok_or_else(|| err("reference", "The repository is invalid."))?;
    validate_repository(&repository).map_err(|e| forge("reference", e))?;
    require_project(
        ctx,
        &project_id,
        opt_text(v, "host").as_deref(),
        &repository,
        "PullRequestOperationError",
    )
    .await
}
async fn fetch_pr(project: &ProjectContext, n: u64) -> Result<Value, RpcFailure> {
    forge_request(
        "GET",
        &project.host,
        &repo_path(&project.repository, &format!("/pulls/{n}")),
        &[],
        None,
        "detail",
    )
    .await
    .map(|r| r.body)
    .map_err(|e| forge("detail", e))
}
async fn files(project: &ProjectContext, n: u64) -> Result<Vec<Value>, RpcFailure> {
    let mut out = Vec::new();
    for page in 1..=3 {
        let r = forge_request(
            "GET",
            &project.host,
            &repo_path(&project.repository, &format!("/pulls/{n}/files")),
            &[("per_page", "100".into()), ("page", page.to_string())],
            None,
            "files",
        )
        .await
        .map_err(|e| forge("files", e))?;
        let batch = r.body.as_array().cloned().unwrap_or_default();
        let count = batch.len();
        out.extend(batch);
        if count < 100 {
            break;
        }
    }
    Ok(out)
}
async fn viewer(host: &str) -> Option<String> {
    forge_request("GET", host, "/user", &[], None, "viewer")
        .await
        .ok()
        .and_then(|r| text(&r.body, "login"))
}
fn capabilities() -> Value {
    json!({"diff":true,"comment":true,"actions":["merge","ready","draft","close","reopen","delete-branch","update-branch","enable-auto-merge","disable-auto-merge","approve-workflows"],"mergeMethods":["merge","squash","rebase"],"deleteBranch":true,"updateMethods":["merge"],"search":true,"reactions":true,"viewedFiles":"environment","review":{"inlineComment":true,"rangeComment":true,"reply":true,"resolve":true,"verdicts":["comment","approve","request-changes"]},"reviewers":{"request":true,"listCandidates":true,"searchCandidates":true},"edit":{"changeRequest":true,"comment":true,"maintainerEdits":true},"stacks":false,"stackActions":false,"labels":true,"mentions":true,"referenceSigils":["#"],"withheldFileDiff":true})
}
fn permissions() -> Value {
    json!({"actions":["merge","ready","draft","close","reopen","delete-branch","update-branch","enable-auto-merge","disable-auto-merge","approve-workflows"],"comment":true,"resolve":true,"verdicts":["comment","approve","request-changes"],"requestReviewers":true,"updateMethods":["merge"],"labels":true,"editChangeRequest":true,"maintainerEdits":true})
}
fn merge_caps() -> Value {
    json!({"merge":true,"squash":true,"rebase":true,"fast-forward":false})
}
fn entry(project: &ProjectContext, pr: &Value) -> Value {
    let number = pr.get("number").and_then(Value::as_u64).unwrap_or(0);
    json!({"provider":"github","host":project.host,"projectId":project.id,"projectTitle":project.title,"repository":project.repository,"number":number,"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"url":pr_url(project, pr, number),"author":actor(pr.get("user")),"headBranch":pr.pointer("/head/ref").cloned().unwrap_or(Value::Null),"baseBranch":pr.pointer("/base/ref").cloned().unwrap_or(Value::Null),"state":pr_state(pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"mergeability":mergeability(pr),"additions":pr.get("additions").and_then(Value::as_u64).unwrap_or(0),"deletions":pr.get("deletions").and_then(Value::as_u64).unwrap_or(0),"createdAt":pr.get("created_at").cloned().unwrap_or_else(||json!(iso_now())),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now())),"viewerReviewRequested":false,"labels":labels(pr.get("labels"))})
}
fn detail_value(project: &ProjectContext, pr: &Value, viewer: Option<&str>) -> Value {
    let mut reviewers = Vec::new();
    if let Some(xs) = pr.get("requested_reviewers").and_then(Value::as_array) {
        reviewers.extend(xs.iter().map(|x| actor(Some(x))));
    }
    let number = pr.get("number").and_then(Value::as_u64).unwrap_or(0);
    let mut value = json!({"provider":"github","capabilities":capabilities(),"viewerPermissions":permissions(),"projectId":project.id,"projectTitle":project.title,"workspaceRoot":project.workspace_root,"repository":project.repository,"number":number,"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"body":pr.get("body").and_then(Value::as_str).unwrap_or_default(),"url":pr_url(project, pr, number),"author":actor(pr.get("user")),"state":pr_state(pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"mergeability":mergeability(pr),"additions":pr.get("additions").and_then(Value::as_u64).unwrap_or(0),"deletions":pr.get("deletions").and_then(Value::as_u64).unwrap_or(0),"changedFiles":pr.get("changed_files").and_then(Value::as_u64).unwrap_or(0),"headBranch":pr.pointer("/head/ref").cloned().unwrap_or(Value::Null),"headRepositoryNameWithOwner":pr.pointer("/head/repo/full_name").cloned().unwrap_or(Value::Null),"baseBranch":pr.pointer("/base/ref").cloned().unwrap_or(Value::Null),"createdAt":pr.get("created_at").cloned().unwrap_or_else(||json!(iso_now())),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now())),"mergedAt":pr.get("merged_at").cloned().unwrap_or(Value::Null),"closedAt":pr.get("closed_at").cloned().unwrap_or(Value::Null),"reviewers":reviewers,"labels":labels(pr.get("labels")),"checks":[],"mergeCapabilities":merge_caps(),"baseComparison":"unknown","autoMergeEnabled":pr.get("auto_merge").is_some_and(|x|!x.is_null()),"visibility":if pr.pointer("/base/repo/private").and_then(Value::as_bool).unwrap_or(false){"private"}else{"public"}});
    if let Some(object) = value.as_object_mut() {
        if let Some(sha) = pr.pointer("/head/sha").and_then(Value::as_str) {
            object.insert("headSha".to_owned(), json!(sha));
        }
        if let Some(sha) = pr.get("merge_commit_sha").and_then(Value::as_str) {
            object.insert("mergeCommitSha".to_owned(), json!(sha));
        }
        if let Some(actor_value) = pr.get("merged_by").filter(|value| !value.is_null()) {
            object.insert("mergedBy".to_owned(), actor(Some(actor_value)));
        }
        if let Some(viewer) = viewer.filter(|viewer| !viewer.is_empty()) {
            object.insert("viewer".to_owned(), json!(viewer));
        }
        if let Some(can_modify) = pr.get("maintainer_can_modify").and_then(Value::as_bool) {
            object.insert("maintainerCanModify".to_owned(), json!(can_modify));
        }
    }
    value
}

fn summary_value(project: &ProjectContext, pr: &Value) -> Value {
    let number = pr.get("number").and_then(Value::as_u64).unwrap_or(0);
    let mut value = json!({"provider":"github","projectId":project.id,"repository":project.repository,"number":number,"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"url":pr_url(project, pr, number),"state":pr_state(pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"headBranch":pr.pointer("/head/ref").cloned().unwrap_or(Value::Null),"baseBranch":pr.pointer("/base/ref").cloned().unwrap_or(Value::Null),"closedAt":pr.get("closed_at").cloned().unwrap_or(Value::Null),"mergedAt":pr.get("merged_at").cloned().unwrap_or(Value::Null),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now())),"author":actor(pr.get("user")),"mergeability":mergeability(pr),"autoMergeEnabled":pr.get("auto_merge").is_some_and(|x|!x.is_null())});
    if let Some(object) = value.as_object_mut() {
        for (wire, api) in [
            ("additions", "additions"),
            ("deletions", "deletions"),
            ("changedFiles", "changed_files"),
        ] {
            if let Some(count) = pr.get(api).and_then(Value::as_u64) {
                object.insert(wire.to_owned(), json!(count));
            }
        }
        if let Some(sha) = pr.pointer("/head/sha").and_then(Value::as_str) {
            object.insert("headSha".to_owned(), json!(sha));
        }
    }
    value
}

fn check(raw: &Value) -> Value {
    let conclusion = raw.get("conclusion").and_then(Value::as_str);
    let state = raw
        .get("status")
        .or_else(|| raw.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("queued")
        .to_ascii_lowercase();
    let status = match conclusion.map(str::to_ascii_lowercase).as_deref() {
        Some("success") => "success",
        Some("failure" | "error" | "timed_out") => "failure",
        Some("action_required") => "action-required",
        Some("neutral") => "neutral",
        Some("cancelled") => "cancelled",
        Some("skipped") => "skipped",
        None if state == "pending" || state == "queued" || state == "in_progress" => "pending",
        None if state == "success" => "success",
        None if state == "failure" || state == "error" => "failure",
        Some(_) | None => "pending",
    };
    json!({
        "name": raw.get("name").or_else(|| raw.get("context")).cloned().unwrap_or_else(|| json!("check")),
        "status": status,
        "description": raw.get("description").or_else(|| raw.get("text")).cloned().unwrap_or(Value::Null),
        "url": raw.get("html_url").or_else(|| raw.get("details_url")).or_else(|| raw.get("target_url")).cloned().unwrap_or(Value::Null),
    })
}

fn head_sha(pr: &Value) -> Option<&str> {
    pr.pointer("/head/sha").and_then(Value::as_str)
}

/// Check runs plus legacy commit statuses, which integrations that predate check runs still post.
async fn fetch_checks(
    project: &ProjectContext,
    sha: Option<&str>,
) -> Result<Vec<Value>, RpcFailure> {
    let Some(sha) = sha.filter(|sha| !sha.is_empty()) else {
        return Ok(vec![]);
    };
    let runs = forge_request(
        "GET",
        &project.host,
        &repo_path(
            &project.repository,
            &format!("/commits/{}/check-runs", encode_segment(sha)),
        ),
        &[("per_page", "100".into())],
        None,
        "checks",
    )
    .await
    .map_err(|e| forge("checks", e))?;
    let statuses = forge_request(
        "GET",
        &project.host,
        &repo_path(
            &project.repository,
            &format!("/commits/{}/status", encode_segment(sha)),
        ),
        &[("per_page", "100".into())],
        None,
        "checks",
    )
    .await
    .map_err(|e| forge("checks", e))?;
    Ok(runs
        .body
        .get("check_runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(
            statuses
                .body
                .get("statuses")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
        .map(check)
        .collect())
}

const LIST_SEARCH_QUERY: &str = r"query($q:String!,$first:Int!,$after:String){search(query:$q,type:ISSUE,first:$first,after:$after){pageInfo{hasNextPage endCursor} nodes{... on PullRequest{number title url state isDraft mergeable additions deletions createdAt updatedAt headRefName baseRefName headRefOid repository{nameWithOwner} author{__typename login avatarUrl ... on User{name}} labels(first:20){nodes{name color description}}}}}}";

/// One search qualifier value, quoted. Quotes and control characters could break out of it.
fn qualifier(value: &str) -> Result<String, RpcFailure> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 200
        || value.contains('"')
        || value.contains('\\')
        || value.chars().any(char::is_control)
    {
        return Err(err("list", "A list filter value is invalid."));
    }
    Ok(format!("\"{value}\""))
}

fn qualifier_names(value: Option<&Value>) -> Result<Vec<String>, RpcFailure> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|name| {
            name.as_str()
                .ok_or_else(|| err("list", "A list filter value is invalid."))
                .and_then(qualifier)
        })
        .collect()
}

/// The GitHub search qualifiers for involvement, filters, and free text, or `None` when the plain
/// REST listing already answers the request. Free text is one quoted phrase, so it can never add
/// a qualifier such as another `repo:`.
fn search_qualifiers(input: &Value) -> Result<Option<String>, RpcFailure> {
    let mut q = vec![];
    match input
        .get("involvement")
        .and_then(Value::as_str)
        .unwrap_or("all")
    {
        "all" => {}
        "authored" => q.push("author:@me".to_owned()),
        "reviewing" => q.push("review-requested:@me".to_owned()),
        _ => return Err(err("list", "The pull-request involvement is invalid.")),
    }
    if let Some(filters) = input.get("filters").filter(|filters| !filters.is_null()) {
        if !filters.is_object() {
            return Err(err("list", "The pull-request filters are invalid."));
        }
        let pick = |key: &str, table: &[(&str, &str)]| -> Result<Option<String>, RpcFailure> {
            match filters.get(key).and_then(Value::as_str) {
                None => Ok(None),
                Some(value) => table
                    .iter()
                    .find(|(wire, _)| *wire == value)
                    .map(|(_, qualifier)| Some((*qualifier).to_owned()))
                    .ok_or_else(|| err("list", format!("The {key} filter is invalid."))),
            }
        };
        q.extend(pick(
            "draft",
            &[("only", "draft:true"), ("hide", "draft:false")],
        )?);
        q.extend(pick(
            "review",
            &[
                ("approved", "review:approved"),
                ("changes-requested", "review:changes_requested"),
                ("review-required", "review:required"),
                ("none", "review:none"),
            ],
        )?);
        q.extend(pick(
            "checks",
            &[("passing", "status:success"), ("failing", "status:failure")],
        )?);
        for group in filters
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(10)
        {
            let names = qualifier_names(Some(group))?;
            if !names.is_empty() {
                q.push(format!("label:{}", names.join(",")));
            }
        }
        for name in qualifier_names(filters.get("excludedLabels"))? {
            q.push(format!("-label:{name}"));
        }
        if let Some(author) = filters.get("author").and_then(Value::as_str) {
            let author = author.trim();
            if author.eq_ignore_ascii_case("@me") || author.eq_ignore_ascii_case("me") {
                q.push("author:@me".to_owned());
            } else {
                q.push(format!("author:{}", qualifier(author)?));
            }
        }
    }
    if let Some(text) = opt_text(input, "query") {
        let phrase = text.replace(['"', '\\'], " ");
        if phrase.len() > 200 || phrase.chars().any(char::is_control) {
            return Err(err("list", "The search text is invalid."));
        }
        if !phrase.trim().is_empty() {
            q.push(format!("\"{}\"", phrase.trim()));
        }
    }
    Ok((!q.is_empty()).then(|| q.join(" ")))
}

/// A GraphQL search node in the REST shape `entry` reads.
fn search_node_to_rest(node: &Value) -> Option<Value> {
    let number = node.get("number")?.as_u64()?;
    let state = node.get("state").and_then(Value::as_str).unwrap_or("OPEN");
    let author = node
        .get("author")
        .filter(|author| author.is_object())
        .map_or(Value::Null, |author| {
            json!({
                "login": author.get("login"),
                "name": author.get("name"),
                "avatar_url": author.get("avatarUrl"),
                "type": if author.get("__typename").and_then(Value::as_str) == Some("Bot") { "Bot" } else { "User" },
            })
        });
    Some(json!({
        "number": number,
        "title": node.get("title"),
        "html_url": node.get("url"),
        "user": author,
        "state": if state == "OPEN" { "open" } else { "closed" },
        "merged_at": if state == "MERGED" { node.get("updatedAt").cloned().unwrap_or(Value::Null) } else { Value::Null },
        "draft": node.get("isDraft"),
        "mergeable": match node.get("mergeable").and_then(Value::as_str) {
            Some("MERGEABLE") => json!(true),
            Some("CONFLICTING") => json!(false),
            _ => Value::Null,
        },
        "additions": node.get("additions"),
        "deletions": node.get("deletions"),
        "created_at": node.get("createdAt"),
        "updated_at": node.get("updatedAt"),
        "head": {"ref": node.get("headRefName"), "sha": node.get("headRefOid")},
        "base": {"ref": node.get("baseRefName")},
        "labels": node.pointer("/labels/nodes").cloned().unwrap_or_else(|| json!([])),
    }))
}

/// Cursor keys are lower case so a scope keeps its cursor however a project spells it.
fn list_key(project: &ProjectContext) -> String {
    format!("{}\n{}", project.host, project.repository).to_ascii_lowercase()
}

fn encode_cursor(cursor: &Value) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(cursor.to_string())
}

fn decode_cursor(raw: &str) -> Option<Value> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
}

type ListPage = (Vec<Value>, Option<Value>);

async fn rest_page(
    project: &ProjectContext,
    state: &str,
    per_page: u64,
    cursor: Option<&Value>,
) -> Result<ListPage, ForgeError> {
    let page = cursor
        .and_then(|cursor| cursor.get("page"))
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1);
    let response = forge_request(
        "GET",
        &project.host,
        &repo_path(&project.repository, "/pulls"),
        &[
            (
                "state",
                if state == "open" {
                    "open".into()
                } else {
                    "all".into()
                },
            ),
            ("per_page", per_page.to_string()),
            ("page", page.to_string()),
            ("sort", "updated".into()),
            ("direction", "desc".into()),
        ],
        None,
        "list",
    )
    .await?;
    let rows = response.body.as_array().cloned().unwrap_or_default();
    // Whether more pages exist is decided by what the forge returned, before the state filter
    // narrows the page; otherwise a filtered-down page would end the listing early.
    let next = (rows.len() as u64 >= per_page).then(|| json!({ "page": page + 1 }));
    let rows = rows
        .into_iter()
        .filter(|pr| state == "all" || pr_state(pr) == state)
        .collect();
    Ok((rows, next))
}

async fn search_page(
    project: &ProjectContext,
    state: &str,
    qualifiers: &str,
    per_page: u64,
    cursor: Option<&Value>,
) -> Result<ListPage, ForgeError> {
    let state_qualifier = match state {
        "open" => "is:open",
        "closed" => "is:closed is:unmerged",
        "merged" => "is:merged",
        _ => "",
    };
    let q = format!(
        "repo:{} is:pr {state_qualifier} {qualifiers} sort:updated-desc",
        project.repository
    )
    .split_whitespace()
    .collect::<Vec<_>>()
    .join(" ");
    let after = cursor
        .and_then(|cursor| cursor.get("after"))
        .cloned()
        .unwrap_or(Value::Null);
    let data = forge_graphql(
        &project.host,
        LIST_SEARCH_QUERY,
        json!({"q": q, "first": per_page, "after": after}),
        "list",
    )
    .await?;
    let search = data.get("search").unwrap_or(&Value::Null);
    let rows = search
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| {
            node.pointer("/repository/nameWithOwner")
                .and_then(Value::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case(&project.repository))
        })
        .filter_map(search_node_to_rest)
        .collect();
    let next = (search
        .pointer("/pageInfo/hasNextPage")
        .and_then(Value::as_bool)
        == Some(true))
    .then(|| {
        search
            .pointer("/pageInfo/endCursor")
            .and_then(Value::as_str)
    })
    .flatten()
    .map(|after| json!({ "after": after }));
    Ok((rows, next))
}

#[allow(clippy::too_many_lines)]
async fn list(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let state = input.get("state").and_then(Value::as_str).unwrap_or("open");
    if !matches!(state, "all" | "open" | "closed" | "merged") {
        return Err(err("list", "The pull-request state is invalid."));
    }
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 500);
    let per_page = limit.min(100);
    let search = search_qualifiers(&input)?;
    let mut projects = crate::handlers_source_control::resolve_projects(&ctx).await?;
    if let Some(id) = opt_text(&input, "projectId") {
        projects.retain(|p| p.id == id);
    }
    if let Some(ids) = input.get("projectIds").and_then(Value::as_array) {
        let ids = ids
            .iter()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        projects.retain(|p| ids.contains(p.id.as_str()));
    }
    if let Some(host) = opt_text(&input, "host") {
        let host = validate_host(&host).map_err(|e| forge("list", e))?;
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
    let mut truncated = false;
    for p in projects.iter().take(100) {
        if !viewers.contains_key(&p.host)
            && let Some(v) = viewer(&p.host).await
        {
            viewers.insert(p.host.clone(), json!(v));
        }
        let key = list_key(p);
        let cursor = cursors
            .and_then(|cursors| cursors.get(&key))
            .and_then(Value::as_str)
            .and_then(decode_cursor);
        let page = match &search {
            Some(qualifiers) => search_page(p, state, qualifiers, per_page, cursor.as_ref()).await,
            None => rest_page(p, state, per_page, cursor.as_ref()).await,
        };
        match page {
            Ok((rows, continuation)) => {
                entries.extend(rows.iter().map(|pr| entry(p, pr)));
                if let Some(continuation) = continuation {
                    truncated = true;
                    next.insert(key, json!(encode_cursor(&continuation)));
                }
            }
            Err(e) => errors.push(json!({"projectId":p.id,"projectTitle":p.title,"message":e.message(),"reason":e.failure_reason()})),
        }
    }
    // Every row read stays: dropping rows from a slice whose cursor already moved on would lose
    // them for good.
    entries.sort_by(|a, b| {
        b.get("updatedAt")
            .and_then(Value::as_str)
            .cmp(&a.get("updatedAt").and_then(Value::as_str))
    });
    let mut hosts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in &projects {
        hosts.entry(p.host.clone()).or_default().push(p.id.clone());
    }
    let providers = hosts.into_iter().map(|(host, ids)| json!({"host":host,"kind":"github","searchesOnHost":true,"actions":capabilities().get("actions").cloned().unwrap_or(Value::Null),"projectCount":ids.len(),"projectIds":ids,"configured":viewers.contains_key(&host),"detail":Value::Null})).collect::<Vec<_>>();
    Ok(
        json!({"viewers":viewers,"providers":providers,"entries":entries,"errors":errors,"truncated":truncated,"nextCursors":next}),
    )
}

async fn detail(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let pr = fetch_pr(&p, number(&input)?).await?;
    let v = viewer(&p.host).await;
    let mut out = detail_value(&p, &pr, v.as_deref());
    out["checks"] = json!(fetch_checks(&p, head_sha(&pr)).await.unwrap_or_default());
    Ok(out)
}
async fn preview(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    Ok(
        json!({"projectId":p.id,"repository":p.repository,"number":n,"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"url":pr_url(&p, &pr, n),"author":actor(pr.get("user")),"state":pr_state(&pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"createdAt":pr.get("created_at").cloned().unwrap_or_else(||json!(iso_now())),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now()))}),
    )
}
async fn summary(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let pr = fetch_pr(&p, number(&input)?).await?;
    Ok(summary_value(&p, &pr))
}
async fn checks(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let pr = fetch_pr(&p, number(&input)?).await?;
    Ok(
        json!({"state":pr_state(&pr),"checks":fetch_checks(&p, head_sha(&pr)).await?,"workflowApprovalsRequired":0}),
    )
}

/// A GraphQL actor, or `null` for a deleted account (`author: null`) or one without a login.
fn gql_actor(v: Option<&Value>) -> Value {
    let Some(a) = v.filter(|a| a.is_object()) else {
        return Value::Null;
    };
    let Some(login) = a
        .get("login")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|login| !login.is_empty())
    else {
        return Value::Null;
    };
    json!({"login":login,"name":a.get("name").cloned().unwrap_or(Value::Null),"avatarUrl":a.get("avatarUrl").or_else(||a.get("avatar_url")).cloned().unwrap_or(Value::Null),"isBot":a.get("__typename").and_then(Value::as_str)==Some("Bot")})
}
/// A thread comment; one without a node id cannot be addressed and is dropped.
fn gql_comment(v: &Value) -> Option<Value> {
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?;
    Some(
        json!({"id":id,"author":gql_actor(v.get("author")),"body":v.get("body").and_then(Value::as_str).unwrap_or_default(),"createdAt":v.get("createdAt").cloned().filter(|at|!at.is_null()).unwrap_or_else(||json!(iso_now())),"editedAt":v.get("lastEditedAt").cloned().unwrap_or(Value::Null),"url":v.get("url").cloned().unwrap_or(Value::Null)}),
    )
}
fn gql_thread(v: &Value) -> Option<Value> {
    let id = v
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?;
    let path = v
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())?;
    let comments = v
        .get("comments")
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(gql_comment)
        .collect::<Vec<_>>();
    let line = v
        .get("line")
        .and_then(Value::as_u64)
        .filter(|line| *line > 0)
        .map_or(Value::Null, |line| json!(line));
    Some(
        json!({"id":id,"path":path,"line":line,"side":if v.get("side").and_then(Value::as_str)==Some("LEFT"){"left"}else{"right"},"isResolved":v.get("isResolved").and_then(Value::as_bool).unwrap_or(false),"isOutdated":v.get("isOutdated").and_then(Value::as_bool).unwrap_or(false),"comments":comments}),
    )
}
const COMMENT_FIELDS: &str =
    "id body createdAt lastEditedAt url author{__typename login avatarUrl ... on User{name}}";
async fn threads(p: &ProjectContext, n: u64) -> Result<Vec<Value>, RpcFailure> {
    let (owner, repo) = owner_name(&p.repository);
    let q = format!(
        "query($owner:String!,$repo:String!,$number:Int!){{repository(owner:$owner,name:$repo){{pullRequest(number:$number){{reviewThreads(first:100){{nodes{{id path line side isResolved isOutdated comments(first:100){{nodes{{{COMMENT_FIELDS}}}}}}}}}}}}}}}"
    );
    let data = forge_graphql(
        &p.host,
        &q,
        json!({"owner":owner,"repo":repo,"number":n}),
        "activity",
    )
    .await
    .map_err(|e| forge("activity", e))?;
    Ok(data
        .pointer("/repository/pullRequest/reviewThreads/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(gql_thread)
        .collect())
}
fn commit_authors(commit: &Value) -> Vec<Value> {
    let author = actor(commit.get("author"));
    if author.is_null() {
        vec![]
    } else {
        vec![author]
    }
}

/// A REST issue comment or review as a `PullRequestComment`. Its id is the GraphQL node id, the
/// one id every comment write (`updateComment`, `setReaction`) addresses.
fn rest_comment(c: &Value, kind: &str) -> Option<Value> {
    let id = c
        .get("node_id")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())?;
    let created_at = c
        .get("created_at")
        .or_else(|| c.get("submitted_at"))
        .filter(|at| at.as_str().is_some_and(|at| !at.is_empty()))
        .cloned()
        .unwrap_or_else(|| json!(iso_now()));
    Some(
        json!({"id":id,"kind":kind,"author":actor(c.get("user")),"body":c.get("body").and_then(Value::as_str).unwrap_or_default(),"createdAt":created_at,"editedAt":c.get("updated_at").cloned().unwrap_or(Value::Null),"url":c.get("html_url").cloned().unwrap_or(Value::Null),"path":Value::Null,"reviewState":c.get("state").cloned().unwrap_or(Value::Null)}),
    )
}
async fn activity(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    let mut comments = vec![];
    for (suffix, kind) in [
        (format!("/issues/{n}/comments"), "issue-comment"),
        (format!("/pulls/{n}/reviews"), "review"),
    ] {
        let r = forge_request(
            "GET",
            &p.host,
            &repo_path(&p.repository, &suffix),
            &[("per_page", "100".into())],
            None,
            "activity",
        )
        .await
        .map_err(|e| forge("activity", e))?;
        comments.extend(
            r.body
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| rest_comment(c, kind)),
        );
    }
    let commits_r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, &format!("/pulls/{n}/commits")),
        &[("per_page", "100".into())],
        None,
        "activity",
    )
    .await
    .map_err(|e| forge("activity", e))?;
    let commits = commits_r.body.as_array().into_iter().flatten().map(|c| json!({"oid":c.get("sha").cloned().unwrap_or(Value::Null),"messageHeadline":c.pointer("/commit/message").and_then(Value::as_str).unwrap_or_default().lines().next().unwrap_or_default(),"committedDate":c.pointer("/commit/committer/date").cloned().unwrap_or_else(||json!(iso_now())),"authors":commit_authors(c)})).collect::<Vec<_>>();
    Ok(
        json!({"author":actor(pr.get("user")),"reviewers":detail_value(&p,&pr,None).get("reviewers").cloned().unwrap_or(Value::Null),"comments":comments,"commentCount":pr.get("comments").and_then(Value::as_u64).unwrap_or(0)+pr.get("review_comments").and_then(Value::as_u64).unwrap_or(0),"commentsTruncated":false,"reviewThreads":threads(&p,n).await.unwrap_or_default(),"commits":commits,"reactions":[]}),
    )
}

/// One file's text at `rev`. Files over GitHub's 1 MiB contents limit come back without content,
/// so they are read through the blob API; anything past the response cap is refused cleanly.
async fn file_content(p: &ProjectContext, path: &str, rev: &str) -> Result<String, RpcFailure> {
    if path.is_empty() || rev.is_empty() {
        return Ok(String::new());
    }
    let too_large = |e: ForgeError| {
        if e.detail.contains("size limit") {
            err("diffFileContents", "The file is too large to show.")
        } else {
            forge("diffFileContents", e)
        }
    };
    let encoded_path = path
        .split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/");
    let r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, &format!("/contents/{encoded_path}")),
        &[("ref", rev.into())],
        None,
        "diffFileContents",
    )
    .await
    .map_err(too_large)?;
    let mut body = r.body;
    let inline = body.get("encoding").and_then(Value::as_str) == Some("base64")
        && body
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|content| !content.is_empty());
    let size = body.get("size").and_then(Value::as_u64).unwrap_or(0);
    if !inline && size > 0 {
        let sha = text(&body, "sha")
            .filter(|sha| sha.chars().all(|c| c.is_ascii_hexdigit()) && !sha.is_empty())
            .ok_or_else(|| err("diffFileContents", "The forge did not identify the file."))?;
        body = forge_request(
            "GET",
            &p.host,
            &repo_path(&p.repository, &format!("/git/blobs/{sha}")),
            &[],
            None,
            "diffFileContents",
        )
        .await
        .map_err(too_large)?
        .body;
    }
    let encoded = body
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .replace('\n', "");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| {
            err(
                "diffFileContents",
                "The file contents could not be decoded.",
            )
        })?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn diff_file_contents(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let change = input
        .get("changeType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !CHANGE_TYPES.contains(&change) {
        return Err(err("diffFileContents", "The change type is invalid."));
    }
    let oldp = opt_text(&input, "oldPath").unwrap_or_default();
    let newp = opt_text(&input, "newPath").unwrap_or_default();
    if oldp.contains('\0') || newp.contains('\0') || oldp.starts_with('-') || newp.starts_with('-')
    {
        return Err(err("diffFileContents", "The file path is invalid."));
    }
    let pr = fetch_pr(&p, n).await?;
    let base = pr
        .pointer("/base/sha")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let head = opt_text(&input, "commit")
        .or_else(|| head_sha(&pr).map(str::to_owned))
        .unwrap_or_default();
    let old_contents = if change == "new" {
        String::new()
    } else {
        file_content(&p, &oldp, base).await?
    };
    let new_contents = if change == "deleted" {
        String::new()
    } else {
        file_content(&p, &newp, &head).await?
    };
    Ok(json!({"oldContents":old_contents,"newContents":new_contents}))
}

async fn files_viewed(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let v = viewer(&p.host).await.unwrap_or_default();
    let current = files(&p, n)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| Some((text(&f, "filename")?, text(&f, "sha").unwrap_or_default())))
        .collect::<HashMap<_, _>>();
    let host = p.host.clone();
    let repo = p.repository.clone();
    let nn = i64::try_from(n).unwrap_or(i64::MAX);
    let vv = v.clone();
    let rows = ctx.pool.read(move |conn| {
        let mut st = conn.prepare("SELECT path,revision FROM pull_request_files_viewed WHERE provider='github' AND host=?1 AND repository=?2 AND number=?3 AND viewer=?4 LIMIT 500")?;
        Ok(st.query_map(rusqlite::params![host,repo,nn,vv], |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?)))?.collect::<Result<Vec<_>,rusqlite::Error>>()?)
    }).await.map_err(|e| sqlerr("filesViewed", e))?;
    let out = rows
        .into_iter()
        .map(|(path, rev)| {
            let state = match (rev.as_deref(), current.get(&path)) {
                (Some(saved), Some(current)) if saved == current => "viewed",
                (Some(_), Some(_)) => "dismissed",
                (None, _) | (Some(_), None) => "viewed",
            };
            json!({"path":path,"state":state})
        })
        .collect::<Vec<_>>();
    Ok(json!({"files":out,"truncated":false}))
}
async fn set_files_viewed(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let fs = input
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if fs.len() > 500
        || fs.iter().any(|f| {
            f.get("path")
                .and_then(Value::as_str)
                .is_none_or(|s| s.is_empty() || s.len() > 4096 || s.contains('\0'))
        })
    {
        return Err(err("setFilesViewed", "The file list is invalid."));
    }
    let v = viewer(&p.host).await.unwrap_or_default();
    let revisions = files(&p, n)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|file| Some((text(&file, "filename")?, text(&file, "sha")?)))
        .collect::<HashMap<_, _>>();
    let now = iso_now();
    let host = p.host.clone();
    let repo = p.repository.clone();
    let nn = i64::try_from(n).unwrap_or(i64::MAX);
    ctx.pool.write(move |conn| {
        let tx = conn.transaction()?;
        for f in &fs {
            let path = f.get("path").and_then(Value::as_str).unwrap_or_default();
            if f.get("viewed").and_then(Value::as_bool).unwrap_or(false) {
                let revision = f
                    .get("revision")
                    .and_then(Value::as_str)
                    .or_else(|| revisions.get(path).map(String::as_str));
                tx.execute("INSERT INTO pull_request_files_viewed VALUES('github',?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(provider,host,repository,number,viewer,path) DO UPDATE SET revision=excluded.revision,viewed_at=excluded.viewed_at", rusqlite::params![host,repo,nn,v,path,revision,now])?;
            } else {
                tx.execute("DELETE FROM pull_request_files_viewed WHERE provider='github' AND host=?1 AND repository=?2 AND number=?3 AND viewer=?4 AND path=?5", rusqlite::params![host,repo,nn,v,path])?;
            }
        }
        tx.execute("DELETE FROM pull_request_files_viewed WHERE provider='github' AND host=?1 AND repository=?2 AND number=?3 AND viewer=?4 AND path NOT IN (SELECT path FROM pull_request_files_viewed WHERE provider='github' AND host=?1 AND repository=?2 AND number=?3 AND viewer=?4 ORDER BY viewed_at DESC LIMIT 500)", rusqlite::params![host,repo,nn,v])?;
        tx.commit()?; Ok(())
    }).await.map_err(|e| sqlerr("setFilesViewed", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn change_breakdown(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let fs = files(&p, number(&input)?).await?;
    if fs.len() > 300 {
        return Ok(Value::Null);
    }
    let mut m: HashMap<&str, (u64, u64)> = HashMap::new();
    for f in fs {
        let path = f
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let kind = if path.contains("test") || path.contains("spec") {
            "tests"
        } else if path.contains("mock") || path.contains("fixture") {
            "mocks"
        } else if path.contains("generated")
            || std::path::Path::new(&path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"))
        {
            "generated"
        } else if std::path::Path::new(&path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            || path.starts_with("docs/")
        {
            "docs"
        } else {
            "code"
        };
        let e = m.entry(kind).or_default();
        e.0 += f.get("additions").and_then(Value::as_u64).unwrap_or(0);
        e.1 += f.get("deletions").and_then(Value::as_u64).unwrap_or(0);
    }
    let c = |k: &str| {
        let x = m.get(k).copied().unwrap_or((0, 0));
        json!({"additions":x.0,"deletions":x.1})
    };
    Ok(
        json!({"code":c("code"),"tests":c("tests"),"mocks":c("mocks"),"generated":c("generated"),"docs":c("docs")}),
    )
}
async fn linked_threads(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let n = number(&input)?;
    let repo = opt_text(&input, "repository").unwrap_or_default();
    let host = opt_text(&input, "host");
    let rows = ctx.pool.read(|conn| {
        let mut st=conn.prepare("SELECT thread_id,project_id,title,archived_at,payload_json,updated_at FROM orchestration_v2_projection_threads WHERE deleted_at IS NULL ORDER BY updated_at DESC, thread_id ASC")?;
        Ok(st.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,String>(4)?)))?.collect::<Result<Vec<_>,rusqlite::Error>>()?)
    }).await.map_err(|e|sqlerr("linkedThreads",e))?;
    let out=rows.into_iter().filter_map(|(id,pid,title,archived,payload)|{
        let value=serde_json::from_str::<Value>(&payload).ok()?;
        if value.pointer("/lineage/sideChat").and_then(Value::as_bool)==Some(true){return None}
        let linked=value.get("pullRequests").and_then(Value::as_array)?.iter().any(|l|l.get("number").and_then(Value::as_u64)==Some(n)&&l.get("source").and_then(Value::as_str)!=Some("stack-dismissed")&&l.get("repository").and_then(Value::as_str).is_some_and(|r|r.trim().eq_ignore_ascii_case(repo.trim()))&&host.as_deref().is_none_or(|h|l.get("host").and_then(Value::as_str).is_some_and(|r|r.trim().eq_ignore_ascii_case(h.trim()))));
        if !linked{return None}
        let settled=value.get("settledAt").is_some_and(|v|!v.is_null())||value.get("settledOverride").and_then(Value::as_str)==Some("settled");
        Some(json!({"id":id,"projectId":pid,"title":title,"archivedAt":archived,"settled":settled}))
    }).collect::<Vec<_>>();
    Ok(json!({"threads":out}))
}

async fn routing(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let v = viewer(&p.host).await.unwrap_or_else(|| "unknown".into());
    Ok(
        json!({"accountId":v,"host":p.host,"provider":"github","viewer":v,"projectTitle":p.title,"workspaceRoot":p.workspace_root}),
    )
}
async fn routing_identity(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let host = validate_host(&opt_text(&input, "host").unwrap_or_default())
        .map_err(|e| forge("routingIdentity", e))?;
    if !crate::handlers_source_control::host_allowed(&ctx, &host).await {
        return Err(err(
            "routingIdentity",
            "The host is not a GitHub host this server reads.",
        ));
    }
    let v = viewer(&host).await.ok_or_else(|| {
        crate::handlers_source_control::tagged_failure(
            "PullRequestUnavailableError",
            json!({"reason":"cli-unauthenticated","host":host}),
        )
    })?;
    Ok(json!({"accountId":v,"host":host,"provider":"github","viewer":v}))
}
async fn stack(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let _ = project(&ctx, &input).await?;
    Ok(Value::Null)
}
async fn list_stats(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let mut out = vec![];
    for r in input
        .get("refs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(500)
    {
        let p = project(&ctx, r).await?;
        let pr = fetch_pr(&p, number(r)?).await?;
        out.push(json!({"projectId":p.id,"host":p.host,"repository":p.repository,"number":number(r)?,"additions":pr.get("additions").and_then(Value::as_u64).unwrap_or(0),"deletions":pr.get("deletions").and_then(Value::as_u64).unwrap_or(0)}));
    }
    Ok(json!({"stats":out}))
}
async fn filter_options(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let mut list_input = json!({"state":"all","limit":50});
    if let Some(q) = input.get("query") {
        list_input["query"] = q.clone();
    }
    for k in ["projectId", "projectIds", "host"] {
        if let Some(v) = input.get(k) {
            list_input[k] = v.clone();
        }
    }
    let listed = list(ctx, list_input).await?;
    let entries = listed
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let kind = input
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mut out = json!({"labels":[],"authors":[],"references":[],"truncated":false});
    if kind == "labels" {
        let mut m = BTreeMap::new();
        for e in entries {
            for l in e
                .get("labels")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(n) = l.get("name").and_then(Value::as_str) {
                    m.insert(n.to_owned(), l.clone());
                }
            }
        }
        out["labels"] = json!(m.into_values().collect::<Vec<_>>());
    } else if kind == "authors" {
        let mut m = BTreeMap::new();
        for e in entries {
            if let Some(n) = e.pointer("/author/login").and_then(Value::as_str) {
                m.insert(
                    n.to_owned(),
                    e.get("author").cloned().unwrap_or(Value::Null),
                );
            }
        }
        out["authors"] = json!(m.into_values().collect::<Vec<_>>());
    } else if kind == "references" {
        out["references"]=json!(entries.iter().map(|e|json!({"reference":format!("#{}",e.get("number").and_then(Value::as_u64).unwrap_or(0)),"kind":"change-request","number":e.get("number").cloned().unwrap_or(Value::Null),"title":e.get("title").cloned().unwrap_or(Value::Null),"state":e.get("state").cloned().unwrap_or(Value::Null)})).collect::<Vec<_>>());
    } else {
        return Err(err("filterOptions", "The option kind is invalid."));
    }
    Ok(out)
}

const BRANCH_TO_DELETE: &str = r"query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,name:$name){pullRequest(number:$number){state headRefName headRefOid baseRefName headRepository{id nameWithOwner}}}}";
const SOURCE_BRANCH: &str = r"query($id:ID!,$ref:String!){node(id:$id){__typename ... on Repository{defaultBranchRef{name} ref(qualifiedName:$ref){target{oid}}}}}";
const DELETE_REF: &str =
    r"mutation($input:UpdateRefsInput!){updateRefs(input:$input){clientMutationId}}";

/// Mirrors `GitHubPullRequestApi` branch deletion: never for an open pull request, never the base
/// or default branch, always in the head repository (a fork's branch lives there, not in the base),
/// and only while the branch still points at the pull request's head (`beforeOid` makes the
/// delete itself compare-and-swap).
async fn delete_branch(p: &ProjectContext, n: u64) -> Result<(), RpcFailure> {
    let (owner, name) = owner_name(&p.repository);
    let data = forge_graphql(
        &p.host,
        BRANCH_TO_DELETE,
        json!({"owner":owner,"name":name,"number":n}),
        "runAction",
    )
    .await
    .map_err(|e| forge("runAction", e))?;
    let branch = data
        .pointer("/repository/pullRequest")
        .filter(|branch| branch.is_object())
        .ok_or_else(|| err("runAction", "The pull request was not found."))?;
    if branch.get("state").and_then(Value::as_str) == Some("OPEN") {
        return Err(err(
            "runAction",
            "An open pull request's branch cannot be deleted.",
        ));
    }
    let (Some(repository_id), Some(head_ref), Some(head_oid)) = (
        branch.pointer("/headRepository/id").and_then(Value::as_str),
        branch.get("headRefName").and_then(Value::as_str),
        branch.get("headRefOid").and_then(Value::as_str),
    ) else {
        return Err(err(
            "runAction",
            "The pull request's source branch is unavailable.",
        ));
    };
    if head_ref.is_empty() || Some(head_ref) == branch.get("baseRefName").and_then(Value::as_str) {
        return Err(err(
            "runAction",
            "The pull request's branch is not safe to delete.",
        ));
    }
    let qualified = format!("refs/heads/{head_ref}");
    let source = forge_graphql(
        &p.host,
        SOURCE_BRANCH,
        json!({"id":repository_id,"ref":qualified}),
        "runAction",
    )
    .await
    .map_err(|e| forge("runAction", e))?;
    let Some(repository) = source
        .get("node")
        .filter(|node| node.get("__typename").and_then(Value::as_str) == Some("Repository"))
    else {
        return Err(err(
            "runAction",
            "The pull request's source branch is unavailable.",
        ));
    };
    let Some(reference) = repository.get("ref").filter(|r| r.is_object()) else {
        return Ok(());
    };
    if repository
        .pointer("/defaultBranchRef/name")
        .and_then(Value::as_str)
        .is_none_or(|default| default == head_ref)
    {
        return Err(err(
            "runAction",
            "The pull request's branch is not safe to delete.",
        ));
    }
    if reference.pointer("/target/oid").and_then(Value::as_str) != Some(head_oid) {
        return Err(err(
            "runAction",
            "The branch moved past the pull request's head, so it was not deleted.",
        ));
    }
    forge_graphql(
        &p.host,
        DELETE_REF,
        json!({"input":{"repositoryId":repository_id,"refUpdates":[{"name":qualified,"beforeOid":head_oid,"afterOid":"0000000000000000000000000000000000000000"}]}}),
        "runAction",
    )
    .await
    .map_err(|e| forge("runAction", e))?;
    Ok(())
}

/// The head a workflow approval is pinned to: commit, branch, and the repository it lives in.
fn pr_head(pr: &Value) -> Option<(String, String, String)> {
    let sha = head_sha(pr).filter(|sha| !sha.is_empty())?;
    let branch = pr
        .pointer("/head/ref")
        .and_then(Value::as_str)
        .filter(|branch| !branch.is_empty())?;
    let repository = pr
        .pointer("/head/repo/full_name")
        .and_then(Value::as_str)
        .filter(|repository| !repository.is_empty())?;
    Some((
        sha.to_owned(),
        branch.to_owned(),
        repository.to_ascii_lowercase(),
    ))
}

/// Approves only runs of this pull request's exact head (commit, branch, head repository), and
/// re-reads the head before every approval so a push in between cannot get other code approved.
async fn approve_workflows(p: &ProjectContext, n: u64, pr: &Value) -> Result<(), RpcFailure> {
    let head =
        pr_head(pr).ok_or_else(|| err("runAction", "The pull request head is unavailable."))?;
    let (sha, branch, head_repository) = &head;
    let mut approvals = vec![];
    for page in 1..=5_u32 {
        let r = forge_request(
            "GET",
            &p.host,
            &repo_path(&p.repository, "/actions/runs"),
            &[
                ("head_sha", sha.clone()),
                ("branch", branch.clone()),
                ("event", "pull_request".into()),
                ("status", "action_required".into()),
                ("per_page", "100".into()),
                ("page", page.to_string()),
            ],
            None,
            "runAction",
        )
        .await
        .map_err(|e| forge("runAction", e))?;
        let runs = r
            .body
            .get("workflow_runs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for run in &runs {
            let same_head = run.get("head_sha").and_then(Value::as_str) == Some(sha.as_str())
                && run.get("head_branch").and_then(Value::as_str) == Some(branch.as_str())
                && run
                    .pointer("/head_repository/full_name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(head_repository));
            // Fork runs carry no pull requests; a run that names some must name this one.
            let same_pull_request = run
                .get("pull_requests")
                .and_then(Value::as_array)
                .is_none_or(|prs| {
                    prs.is_empty()
                        || prs
                            .iter()
                            .any(|x| x.get("number").and_then(Value::as_u64) == Some(n))
                });
            if same_head
                && same_pull_request
                && let Some(id) = run.get("id").and_then(Value::as_u64)
            {
                approvals.push(id);
            }
        }
        if runs.len() < 100 {
            break;
        }
    }
    for id in approvals {
        let current = fetch_pr(p, n).await?;
        if pr_head(&current).as_ref() != Some(&head) {
            return Err(err(
                "runAction",
                "The pull request head changed before its workflows were approved.",
            ));
        }
        forge_request(
            "POST",
            &p.host,
            &repo_path(&p.repository, &format!("/actions/runs/{id}/approve")),
            &[],
            None,
            "runAction",
        )
        .await
        .map_err(|e| forge("runAction", e))?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn run_action(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if let Some(expected) = opt_text(&input, "expectedHeadSha")
        && pr.pointer("/head/sha").and_then(Value::as_str) != Some(expected.as_str())
    {
        return Err(err(
            "runAction",
            "The pull request head changed before the action ran.",
        ));
    }
    match action {
        "merge" => {
            let method = input
                .get("mergeMethod")
                .and_then(Value::as_str)
                .unwrap_or("merge");
            if !matches!(method, "merge" | "squash" | "rebase") {
                return Err(err("runAction", "The merge method is invalid."));
            }
            forge_request("PUT",&p.host,&repo_path(&p.repository,&format!("/pulls/{n}/merge")),&[],Some(json!({"merge_method":method,"sha":pr.pointer("/head/sha").cloned().unwrap_or(Value::Null)})),"runAction").await.map_err(|e|forge("runAction",e))?;
        }
        "close" | "reopen" => {
            let state = if action == "close" { "closed" } else { "open" };
            forge_request(
                "PATCH",
                &p.host,
                &repo_path(&p.repository, &format!("/pulls/{n}")),
                &[],
                Some(json!({"state":state})),
                "runAction",
            )
            .await
            .map_err(|e| forge("runAction", e))?;
        }
        "ready" | "draft" => {
            let mutation = if action == "ready" {
                "markPullRequestReadyForReview"
            } else {
                "convertPullRequestToDraft"
            };
            let q = format!(
                "mutation($id:ID!){{{mutation}(input:{{pullRequestId:$id}}){{clientMutationId}}}}"
            );
            forge_graphql(
                &p.host,
                &q,
                json!({"id":pr.get("node_id").cloned().unwrap_or(Value::Null)}),
                "runAction",
            )
            .await
            .map_err(|e| forge("runAction", e))?;
        }
        "delete-branch" => delete_branch(&p, n).await?,
        "update-branch" => {
            forge_request("PUT",&p.host,&repo_path(&p.repository,&format!("/pulls/{n}/update-branch")),&[],Some(json!({"expected_head_sha":pr.pointer("/head/sha").cloned().unwrap_or(Value::Null)})),"runAction").await.map_err(|e|forge("runAction",e))?;
        }
        "enable-auto-merge" => {
            let method = match input
                .get("mergeMethod")
                .and_then(Value::as_str)
                .unwrap_or("merge")
            {
                "merge" => "MERGE",
                "squash" => "SQUASH",
                "rebase" => "REBASE",
                _ => return Err(err("runAction", "The merge method is invalid.")),
            };
            forge_graphql(
                &p.host,
                "mutation($id:ID!,$method:PullRequestMergeMethod!){enablePullRequestAutoMerge(input:{pullRequestId:$id,mergeMethod:$method}){clientMutationId}}",
                json!({"id":pr.get("node_id").cloned().unwrap_or(Value::Null),"method":method}),
                "runAction",
            )
            .await
            .map_err(|e| forge("runAction", e))?;
        }
        "disable-auto-merge" => {
            forge_graphql(
                &p.host,
                "mutation($id:ID!){disablePullRequestAutoMerge(input:{pullRequestId:$id}){clientMutationId}}",
                json!({"id":pr.get("node_id").cloned().unwrap_or(Value::Null)}),
                "runAction",
            )
            .await
            .map_err(|e| forge("runAction", e))?;
        }
        "approve-workflows" => approve_workflows(&p, n, &pr).await?,
        "revert" => {
            return Err(err(
                "runAction",
                "GitHub has no single revert-pull-request operation.",
            ));
        }
        _ => return Err(err("runAction", "The pull-request action is invalid.")),
    }
    publish_refresh(ctx.paths.db_path.clone());
    if input.get("replyWithSummary").and_then(Value::as_bool) == Some(true) {
        let pr = fetch_pr(&p, n).await?;
        Ok(summary_value(&p, &pr))
    } else {
        Ok(Value::Null)
    }
}
async fn comment(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let body = input
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if body.trim().is_empty() || body.len() > 65_536 {
        return Err(err("comment", "The comment body is invalid."));
    }
    forge_request(
        "POST",
        &p.host,
        &repo_path(
            &p.repository,
            &format!("/issues/{}/comments", number(&input)?),
        ),
        &[],
        Some(json!({"body":body})),
        "comment",
    )
    .await
    .map_err(|e| forge("comment", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn update(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let mut body = Map::new();
    if let Some(t) = opt_text(&input, "title") {
        if t.len() > 1024 {
            return Err(err("update", "The title is too long."));
        }
        body.insert("title".into(), json!(t));
    }
    if let Some(b) = input.get("body").and_then(Value::as_str) {
        if b.len() > 65_536 {
            return Err(err("update", "The body is too long."));
        }
        body.insert("body".into(), json!(b));
    }
    if let Some(v) = input.get("maintainerCanModify").and_then(Value::as_bool) {
        body.insert("maintainer_can_modify".into(), json!(v));
    }
    if !body.is_empty() {
        forge_request(
            "PATCH",
            &p.host,
            &repo_path(&p.repository, &format!("/pulls/{}", number(&input)?)),
            &[],
            Some(Value::Object(body)),
            "update",
        )
        .await
        .map_err(|e| forge("update", e))?;
        publish_refresh(ctx.paths.db_path.clone());
    }
    Ok(Value::Null)
}
/// Comment edits go through GraphQL with the comment's node id, the id `activity` hands out, after
/// proving the comment belongs to this pull request.
async fn update_comment(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let id = opt_text(&input, "commentId")
        .filter(|id| !id.starts_with('-') && id.len() <= 256)
        .ok_or_else(|| err("updateComment", "The comment id is invalid."))?;
    let body = input
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if body.trim().is_empty() || body.len() > 65_536 {
        return Err(err("updateComment", "The comment body is invalid."));
    }
    let mutation = match input
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "issue-comment" => {
            "mutation($commentId:ID!,$body:String!){updateIssueComment(input:{id:$commentId,body:$body}){issueComment{id}}}"
        }
        "review-comment" => {
            "mutation($commentId:ID!,$body:String!){updatePullRequestReviewComment(input:{pullRequestReviewCommentId:$commentId,body:$body}){pullRequestReviewComment{id}}}"
        }
        _ => return Err(err("updateComment", "The comment kind is invalid.")),
    };
    require_subject(&p, n, &id, "updateComment").await?;
    forge_graphql(
        &p.host,
        mutation,
        json!({"commentId":id,"body":body}),
        "updateComment",
    )
    .await
    .map_err(|e| forge("updateComment", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}

/// A review position as GitHub's `(line, side)`, or `None` when the draft names no usable line.
fn review_line(position: &Value) -> Option<(u64, &'static str)> {
    let line = |key: &str| position.get(key).and_then(Value::as_u64).filter(|l| *l > 0);
    match position.get("kind").and_then(Value::as_str)? {
        "deleted" => Some((line("oldLine")?, "LEFT")),
        "context" if position.get("side").and_then(Value::as_str) == Some("left") => {
            Some((line("oldLine")?, "LEFT"))
        }
        "added" | "context" => Some((line("newLine")?, "RIGHT")),
        _ => None,
    }
}

/// Every draft becomes a review comment or the whole review is refused: dropping one silently
/// would post a review missing what its author wrote.
fn review_comments(input: &Value) -> Result<Vec<Value>, RpcFailure> {
    let invalid = |index: usize, why: &str| {
        err(
            "submitReview",
            format!("Review comment {} is invalid: {why}", index + 1),
        )
    };
    input
        .get("comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, draft)| {
            let path = draft
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| {
                    !path.trim().is_empty() && !path.starts_with('-') && !path.contains('\0')
                })
                .ok_or_else(|| invalid(index, "the file path is missing."))?;
            let body = draft
                .get("body")
                .and_then(Value::as_str)
                .filter(|body| !body.trim().is_empty() && body.len() <= 65_536)
                .ok_or_else(|| invalid(index, "the comment is empty."))?;
            let (line, side) = draft
                .get("position")
                .and_then(review_line)
                .ok_or_else(|| invalid(index, "the line is not in the diff."))?;
            let mut comment = json!({"path": path, "line": line, "side": side, "body": body});
            if let Some(start) = draft.get("startPosition").filter(|s| !s.is_null()) {
                let (start_line, start_side) = review_line(start)
                    .ok_or_else(|| invalid(index, "the range start is not in the diff."))?;
                if start_side == side && start_line > line {
                    return Err(invalid(index, "the range starts after it ends."));
                }
                if (start_line, start_side) != (line, side) {
                    comment["start_line"] = json!(start_line);
                    comment["start_side"] = json!(start_side);
                }
            }
            Ok(comment)
        })
        .collect()
}

async fn submit_review(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let event = match input
        .get("verdict")
        .and_then(Value::as_str)
        .unwrap_or_default()
    {
        "comment" => "COMMENT",
        "approve" => "APPROVE",
        "request-changes" => "REQUEST_CHANGES",
        _ => return Err(err("submitReview", "The review verdict is invalid.")),
    };
    let comments = review_comments(&input)?;
    let expected = opt_text(&input, "expectedHeadSha");
    if let Some(expected) = &expected {
        let pr = fetch_pr(&p, n).await?;
        if head_sha(&pr) != Some(expected.as_str()) {
            return Err(err(
                "submitReview",
                "The pull request head changed before the review ran.",
            ));
        }
    }
    let mut payload = json!({"event":event,"body":input.get("body").and_then(Value::as_str).unwrap_or_default(),"comments":comments});
    // Pins the review to the commit the reviewer read; GitHub refuses it once the head moves.
    if let Some(expected) = expected {
        payload["commit_id"] = json!(expected);
    }
    forge_request(
        "POST",
        &p.host,
        &repo_path(&p.repository, &format!("/pulls/{n}/reviews")),
        &[],
        Some(payload),
        "submitReview",
    )
    .await
    .map_err(|e| forge("submitReview", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn thread_comments(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let id = opt_text(&input, "threadId")
        .ok_or_else(|| err("threadComments", "The thread id is invalid."))?;
    require_subject(&p, n, &id, "threadComments").await?;
    let q = format!(
        "query($id:ID!,$cursor:String){{node(id:$id){{... on PullRequestReviewThread{{comments(first:100,after:$cursor){{nodes{{{COMMENT_FIELDS}}} pageInfo{{hasNextPage endCursor}}}}}}}}}}"
    );
    let data = forge_graphql(
        &p.host,
        &q,
        json!({"id":id,"cursor":input.get("cursor").cloned().unwrap_or(Value::Null)}),
        "threadComments",
    )
    .await
    .map_err(|e| forge("threadComments", e))?;
    let c = data
        .pointer("/node/comments")
        .cloned()
        .unwrap_or(Value::Null);
    let xs = c
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(gql_comment)
        .collect::<Vec<_>>();
    let next = if c.pointer("/pageInfo/hasNextPage").and_then(Value::as_bool) == Some(true) {
        c.pointer("/pageInfo/endCursor")
            .cloned()
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    Ok(json!({"comments":xs,"nextCursor":next}))
}
async fn reply_thread(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let id = opt_text(&input, "threadId")
        .ok_or_else(|| err("replyToThread", "The thread id is invalid."))?;
    let body = input
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if body.trim().is_empty() || body.len() > 65_536 {
        return Err(err("replyToThread", "The reply body is invalid."));
    }
    require_subject(&p, number(&input)?, &id, "replyToThread").await?;
    forge_graphql(&p.host,"mutation($threadId:ID!,$body:String!){addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$threadId,body:$body}){comment{id}}}",json!({"threadId":id,"body":body}),"replyToThread").await.map_err(|e|forge("replyToThread",e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn resolve_thread(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let id = opt_text(&input, "threadId")
        .ok_or_else(|| err("setThreadResolution", "The thread id is invalid."))?;
    let resolved = input
        .get("resolved")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mutation = if resolved {
        "resolveReviewThread"
    } else {
        "unresolveReviewThread"
    };
    require_subject(&p, number(&input)?, &id, "setThreadResolution").await?;
    let q = format!(
        "mutation($threadId:ID!){{{mutation}(input:{{threadId:$threadId}}){{thread{{id}}}}}}"
    );
    forge_graphql(&p.host, &q, json!({"threadId":id}), "setThreadResolution")
        .await
        .map_err(|e| forge("setThreadResolution", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn reaction(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let content = input
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let mapped = match content {
        "thumbs-up" => "THUMBS_UP",
        "thumbs-down" => "THUMBS_DOWN",
        "laugh" => "LAUGH",
        "hooray" => "HOORAY",
        "confused" => "CONFUSED",
        "heart" => "HEART",
        "rocket" => "ROCKET",
        "eyes" => "EYES",
        _ => return Err(err("setReaction", "The reaction is invalid.")),
    };
    let n = number(&input)?;
    let subject = if let Some(subject) = opt_text(&input, "subjectId") {
        require_subject(&p, n, &subject, "setReaction").await?;
        subject
    } else {
        fetch_pr(&p, n)
            .await?
            .get("node_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    if subject.is_empty() {
        return Err(err(
            "setReaction",
            "The forge did not identify the subject.",
        ));
    }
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
        "setReaction",
    )
    .await
    .map_err(|e| forge("setReaction", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}

async fn reviewer_candidates(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, "/collaborators"),
        &[("per_page", "100".into())],
        None,
        "reviewerCandidates",
    )
    .await
    .map_err(|e| forge("reviewerCandidates", e))?;
    let query = opt_text(&input, "query").map(|query| query.to_ascii_lowercase());
    let xs=r.body.as_array().into_iter().flatten().filter_map(|u|{let login=u.get("login").and_then(Value::as_str)?;if query.as_ref().is_some_and(|query|!login.to_ascii_lowercase().contains(query)){return None}Some(json!({"login":login,"name":u.get("name").cloned().unwrap_or(Value::Null),"avatarUrl":u.get("avatar_url").cloned().unwrap_or(Value::Null),"isBot":u.get("type").and_then(Value::as_str)==Some("Bot"),"id":login,"kind":"user","isRequested":false}))}).collect::<Vec<_>>();
    Ok(json!({"candidates":xs,"truncated":false}))
}
async fn request_reviewers(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let xs = input
        .get("reviewers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if xs.is_empty() || xs.len() > 25 {
        return Err(err("requestReviewers", "The reviewer batch is invalid."));
    }
    let (mut users, mut teams) = (vec![], vec![]);
    for x in xs {
        let id = x.get("id").and_then(Value::as_str).unwrap_or_default();
        if id.is_empty() || id.starts_with('-') || id.len() > 100 {
            return Err(err("requestReviewers", "A reviewer id is invalid."));
        }
        if x.get("kind").and_then(Value::as_str) == Some("team") {
            teams.push(id.to_owned());
        } else {
            users.push(id.to_owned());
        }
    }
    let method = if input
        .get("requested")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        "POST"
    } else {
        "DELETE"
    };
    forge_request(
        method,
        &p.host,
        &repo_path(
            &p.repository,
            &format!("/pulls/{}/requested_reviewers", number(&input)?),
        ),
        &[],
        Some(json!({"reviewers":users,"team_reviewers":teams})),
        "requestReviewers",
    )
    .await
    .map_err(|e| forge("requestReviewers", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn label_candidates(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let pr = fetch_pr(&p, number(&input)?).await?;
    let applied = labels(pr.get("labels"))
        .iter()
        .filter_map(|l| l.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect::<BTreeSet<_>>();
    let r = forge_request(
        "GET",
        &p.host,
        &repo_path(&p.repository, "/labels"),
        &[("per_page", "100".into())],
        None,
        "labelCandidates",
    )
    .await
    .map_err(|e| forge("labelCandidates", e))?;
    let xs=r.body.as_array().into_iter().flatten().filter_map(|l|{let n=l.get("name").and_then(Value::as_str)?;Some(json!({"name":n,"color":l.get("color").cloned().unwrap_or(Value::Null),"description":l.get("description").cloned().unwrap_or(Value::Null),"isApplied":applied.contains(n)}))}).collect::<Vec<_>>();
    Ok(json!({"candidates":xs,"truncated":false}))
}
async fn set_labels(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let xs = input
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>();
    if xs.is_empty()
        || xs.len() > 25
        || xs
            .iter()
            .any(|x| x.trim().is_empty() || x.len() > 200 || x.starts_with('-'))
    {
        return Err(err("setLabels", "The label batch is invalid."));
    }
    let n = number(&input)?;
    if input
        .get("applied")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        forge_request(
            "POST",
            &p.host,
            &repo_path(&p.repository, &format!("/issues/{n}/labels")),
            &[],
            Some(json!({"labels":xs})),
            "setLabels",
        )
        .await
        .map_err(|e| forge("setLabels", e))?;
    } else {
        for x in xs {
            forge_request(
                "DELETE",
                &p.host,
                &repo_path(
                    &p.repository,
                    &format!("/issues/{n}/labels/{}", encode_segment(x)),
                ),
                &[],
                None,
                "setLabels",
            )
            .await
            .map_err(|e| forge("setLabels", e))?;
        }
    }
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn invalidate(ctx: Arc<ServerContext>, _input: Value) -> Result<Value, RpcFailure> {
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn report_state(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    if !matches!(
        input.get("state").and_then(Value::as_str),
        Some("open" | "closed" | "merged")
    ) {
        return Err(err("reportState", "The pull-request state is invalid."));
    }
    let reference = input
        .get("reference")
        .ok_or_else(|| err("reportState", "The pull-request reference is invalid."))?;
    let _ = project(&ctx, reference).await?;
    let _ = number(reference)?;
    // A reported state changes what linked threads show; their subscribers re-read them.
    publish_linked_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}

async fn review_guide(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    let host = p.host.clone();
    let repo = p.repository.clone();
    let nn = i64::try_from(n).unwrap_or(i64::MAX);
    let stored=ctx.pool.read(move|conn|Ok(conn.query_row("SELECT guide_json FROM pull_request_review_guides WHERE host=?1 AND repository=?2 AND number=?3",rusqlite::params![host,repo,nn],|r|r.get::<_,String>(0)).ok())).await.map_err(|e|sqlerr("reviewGuide",e))?;
    let guide = stored
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or(Value::Null);
    Ok(
        json!({"guide":guide,"run":Value::Null,"currentHeadSha":pr.pointer("/head/sha").cloned().unwrap_or(Value::Null)}),
    )
}
async fn generate_review_guide(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    let fs = files(&p, n).await?;
    let stops = fs
        .iter()
        .filter_map(|file| {
            let path = file.get("filename").and_then(Value::as_str)?;
            if path.is_empty() {
                return None;
            }
            Some(json!({
                "title": path,
                "summary": format!("Review `{path}`."),
                "attention": Value::Null,
                "excerpts": [],
                "files": [{"path": path}],
                "notes": [],
                "questions": [],
            }))
        })
        .collect::<Vec<_>>();
    let model_selection = crate::handlers_settings::current_settings(&ctx)
        .ok()
        .and_then(|settings| settings.get("reviewGuideModelSelection").cloned())
        .filter(|value| !value.is_null())
        .unwrap_or_else(
            || json!({"instanceId":"environment","model":"deterministic-review-guide"}),
        );
    let guide = json!({
        "headSha": pr.pointer("/head/sha").cloned().unwrap_or_else(|| json!("unknown")),
        "generatedAt": iso_now(),
        "modelSelection": model_selection,
        "stops": stops,
    });
    let host = p.host.clone();
    let repo = p.repository.clone();
    let nn = i64::try_from(n).unwrap_or(i64::MAX);
    let text = guide.to_string();
    ctx.pool.write(move|conn|{conn.execute("INSERT INTO pull_request_review_guides VALUES(?1,?2,?3,?4) ON CONFLICT(host,repository,number) DO UPDATE SET guide_json=excluded.guide_json",rusqlite::params![host,repo,nn,text])?;Ok(())}).await.map_err(|e|sqlerr("generateReviewGuide",e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(
        json!({"guide":guide,"run":Value::Null,"currentHeadSha":pr.pointer("/head/sha").cloned().unwrap_or(Value::Null)}),
    )
}

struct RefreshHub {
    revision: AtomicU64,
    linked: AtomicU64,
    sender: broadcast::Sender<(&'static str, u64)>,
}
fn hub(db: std::path::PathBuf) -> Arc<RefreshHub> {
    static HUBS: OnceLock<Mutex<HashMap<std::path::PathBuf, Arc<RefreshHub>>>> = OnceLock::new();
    HUBS.get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(db)
        .or_insert_with(|| {
            let (sender, _) = broadcast::channel(64);
            Arc::new(RefreshHub {
                revision: AtomicU64::new(0),
                linked: AtomicU64::new(0),
                sender,
            })
        })
        .clone()
}
fn publish_refresh(db: std::path::PathBuf) {
    let h = hub(db);
    let r = h.revision.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = h.sender.send(("pull", r));
}
pub fn publish_linked_refresh(db: std::path::PathBuf) {
    let h = hub(db);
    let r = h.linked.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = h.sender.send(("linked", r));
}
fn refresh_stream(
    db: std::path::PathBuf,
    kind: &'static str,
) -> futures_util::stream::BoxStream<'static, Result<Value, RpcFailure>> {
    let rx = hub(db).sender.subscribe();
    stream::unfold(rx, move |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok((k, r)) if k == kind => return Some((Ok(json!(r)), rx)),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
    .boxed()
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
    unary!(router, ctx, "pullRequests.list", list);
    unary!(router, ctx, "pullRequests.listStats", list_stats);
    unary!(router, ctx, "pullRequests.filterOptions", filter_options);
    unary!(router, ctx, "pullRequests.summary", summary);
    unary!(router, ctx, "pullRequests.routing", routing);
    unary!(router, ctx, "pullRequests.stack", stack);
    unary!(router, ctx, "pullRequests.linkedThreads", linked_threads);
    unary!(router, ctx, "pullRequests.detail", detail);
    unary!(router, ctx, "pullRequests.preview", preview);
    unary!(router, ctx, "pullRequests.checks", checks);
    unary!(router, ctx, "pullRequests.activity", activity);
    unary!(router, ctx, "pullRequests.reviewGuide", review_guide);
    unary!(
        router,
        ctx,
        "pullRequests.generateReviewGuide",
        generate_review_guide
    );
    unary!(router, ctx, "pullRequests.threadComments", thread_comments);
    unary!(
        router,
        ctx,
        "pullRequests.diffFileContents",
        diff_file_contents
    );
    unary!(router, ctx, "pullRequests.filesViewed", files_viewed);
    unary!(
        router,
        ctx,
        "pullRequests.changeBreakdown",
        change_breakdown
    );
    unary!(router, ctx, "pullRequests.setFilesViewed", set_files_viewed);
    unary!(router, ctx, "pullRequests.runAction", run_action);
    unary!(router, ctx, "pullRequests.update", update);
    unary!(router, ctx, "pullRequests.comment", comment);
    unary!(router, ctx, "pullRequests.updateComment", update_comment);
    unary!(router, ctx, "pullRequests.submitReview", submit_review);
    unary!(router, ctx, "pullRequests.replyToThread", reply_thread);
    unary!(
        router,
        ctx,
        "pullRequests.setThreadResolution",
        resolve_thread
    );
    unary!(router, ctx, "pullRequests.setReaction", reaction);
    unary!(router, ctx, "pullRequests.invalidate", invalidate);
    unary!(router, ctx, "pullRequests.reportState", report_state);
    unary!(
        router,
        ctx,
        "pullRequests.reviewerCandidates",
        reviewer_candidates
    );
    unary!(
        router,
        ctx,
        "pullRequests.requestReviewers",
        request_reviewers
    );
    unary!(
        router,
        ctx,
        "pullRequests.labelCandidates",
        label_candidates
    );
    unary!(router, ctx, "pullRequests.setLabels", set_labels);
    unary!(
        router,
        ctx,
        "pullRequests.routingIdentity",
        routing_identity
    );
    {
        let db = ctx.paths.db_path.clone();
        router = router.typed_stream(
            "pullRequests.subscribeRefreshes",
            move |_c, _payload: Map<String, Value>| refresh_stream(db.clone(), "pull"),
        );
    }
    {
        let db = ctx.paths.db_path.clone();
        router = router.typed_stream(
            "pullRequests.subscribeLinkedThreadRefreshes",
            move |_c, _payload: Map<String, Value>| refresh_stream(db.clone(), "linked"),
        );
    }
    router
}
