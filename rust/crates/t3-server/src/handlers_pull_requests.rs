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
    ForgeError, ProjectContext, actor, encode_segment, forge_graphql, forge_request, iso_now,
    labels, mergeability, pr_state, pull_operation_error, require_project, validate_host,
    validate_repository,
};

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
    json!({"provider":"github","host":project.host,"projectId":project.id,"projectTitle":project.title,"repository":project.repository,"number":pr.get("number").and_then(Value::as_u64).unwrap_or(0),"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"url":pr.get("html_url").cloned().unwrap_or(Value::Null),"author":actor(pr.get("user")),"headBranch":pr.pointer("/head/ref").cloned().unwrap_or(Value::Null),"baseBranch":pr.pointer("/base/ref").cloned().unwrap_or(Value::Null),"state":pr_state(pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"mergeability":mergeability(pr),"additions":pr.get("additions").and_then(Value::as_u64).unwrap_or(0),"deletions":pr.get("deletions").and_then(Value::as_u64).unwrap_or(0),"createdAt":pr.get("created_at").cloned().unwrap_or_else(||json!(iso_now())),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now())),"viewerReviewRequested":false,"labels":labels(pr.get("labels"))})
}
fn detail_value(project: &ProjectContext, pr: &Value, viewer: Option<&str>) -> Value {
    let mut reviewers = Vec::new();
    if let Some(xs) = pr.get("requested_reviewers").and_then(Value::as_array) {
        reviewers.extend(xs.iter().map(|x| actor(Some(x))));
    }
    let mut value = json!({"provider":"github","capabilities":capabilities(),"viewerPermissions":permissions(),"projectId":project.id,"projectTitle":project.title,"workspaceRoot":project.workspace_root,"repository":project.repository,"number":pr.get("number").and_then(Value::as_u64).unwrap_or(0),"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"body":pr.get("body").and_then(Value::as_str).unwrap_or_default(),"url":pr.get("html_url").cloned().unwrap_or(Value::Null),"author":actor(pr.get("user")),"state":pr_state(pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"mergeability":mergeability(pr),"additions":pr.get("additions").and_then(Value::as_u64).unwrap_or(0),"deletions":pr.get("deletions").and_then(Value::as_u64).unwrap_or(0),"changedFiles":pr.get("changed_files").and_then(Value::as_u64).unwrap_or(0),"headBranch":pr.pointer("/head/ref").cloned().unwrap_or(Value::Null),"headRepositoryNameWithOwner":pr.pointer("/head/repo/full_name").cloned().unwrap_or(Value::Null),"baseBranch":pr.pointer("/base/ref").cloned().unwrap_or(Value::Null),"createdAt":pr.get("created_at").cloned().unwrap_or_else(||json!(iso_now())),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now())),"mergedAt":pr.get("merged_at").cloned().unwrap_or(Value::Null),"closedAt":pr.get("closed_at").cloned().unwrap_or(Value::Null),"reviewers":reviewers,"labels":labels(pr.get("labels")),"checks":[],"mergeCapabilities":merge_caps(),"baseComparison":"unknown","autoMergeEnabled":pr.get("auto_merge").is_some_and(|x|!x.is_null()),"visibility":if pr.pointer("/base/repo/private").and_then(Value::as_bool).unwrap_or(false){"private"}else{"public"}});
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
    let mut value = json!({"provider":"github","projectId":project.id,"repository":project.repository,"number":pr.get("number").and_then(Value::as_u64).unwrap_or(0),"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"url":pr.get("html_url").cloned().unwrap_or(Value::Null),"state":pr_state(pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"headBranch":pr.pointer("/head/ref").cloned().unwrap_or(Value::Null),"baseBranch":pr.pointer("/base/ref").cloned().unwrap_or(Value::Null),"closedAt":pr.get("closed_at").cloned().unwrap_or(Value::Null),"mergedAt":pr.get("merged_at").cloned().unwrap_or(Value::Null),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now())),"author":actor(pr.get("user")),"mergeability":mergeability(pr),"autoMergeEnabled":pr.get("auto_merge").is_some_and(|x|!x.is_null())});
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

async fn fetch_checks(project: &ProjectContext, n: u64) -> Result<Vec<Value>, RpcFailure> {
    let pr = fetch_pr(project, n).await?;
    let Some(sha) = pr.pointer("/head/sha").and_then(Value::as_str) else {
        return Ok(vec![]);
    };
    let r = forge_request(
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
    Ok(r.body
        .get("check_runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(check)
        .collect())
}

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
        let key = format!("{}\n{}", p.host, p.repository);
        let page = input
            .get("cursors")
            .and_then(|c| c.get(&key))
            .and_then(Value::as_str)
            .and_then(|c| {
                base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .decode(c)
                    .ok()
            })
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("page").and_then(Value::as_u64))
            .unwrap_or(1);
        match forge_request(
            "GET",
            &p.host,
            &repo_path(&p.repository, "/pulls"),
            &[
                ("state", if state == "open" { "open".into() } else { "all".into() }),
                ("per_page", limit.min(100).to_string()),
                ("page", page.to_string()),
                ("sort", "updated".into()),
                ("direction", "desc".into()),
            ],
            None,
            "list",
        )
        .await
        {
            Ok(r) => {
                let query = opt_text(&input, "query").map(|q| q.to_ascii_lowercase());
                let mut rows = r.body.as_array().cloned().unwrap_or_default();
                rows.retain(|pr| {
                    (state == "all" || pr_state(pr) == state)
                        && query.as_ref().is_none_or(|q| {
                            pr.get("title").and_then(Value::as_str).unwrap_or_default().to_ascii_lowercase().contains(q)
                                || pr.get("number").and_then(Value::as_u64).is_some_and(|n| n.to_string() == q.trim_start_matches('#'))
                        })
                });
                truncated |= rows.len() as u64 >= limit.min(100);
                entries.extend(rows.iter().map(|pr| entry(p, pr)));
                if rows.len() as u64 >= limit.min(100) {
                    let cursor = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json!({"page":page+1}).to_string());
                    next.insert(key, json!(cursor));
                }
            }
            Err(e) => errors.push(json!({"projectId":p.id,"projectTitle":p.title,"message":e.detail,"reason":if e.status==Some(404){"not-found"}else{"failed"}})),
        }
    }
    entries.sort_by(|a, b| {
        b.get("updatedAt")
            .and_then(Value::as_str)
            .cmp(&a.get("updatedAt").and_then(Value::as_str))
    });
    entries.truncate(usize::try_from(limit).unwrap_or(500));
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
    out["checks"] = json!(fetch_checks(&p, number(&input)?).await.unwrap_or_default());
    Ok(out)
}
async fn preview(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    Ok(
        json!({"projectId":p.id,"repository":p.repository,"number":n,"title":pr.get("title").cloned().unwrap_or_else(||json!("Pull request")),"url":pr.get("html_url").cloned().unwrap_or(Value::Null),"author":actor(pr.get("user")),"state":pr_state(&pr),"isDraft":pr.get("draft").and_then(Value::as_bool).unwrap_or(false),"createdAt":pr.get("created_at").cloned().unwrap_or_else(||json!(iso_now())),"updatedAt":pr.get("updated_at").cloned().unwrap_or_else(||json!(iso_now()))}),
    )
}
async fn summary(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let pr = fetch_pr(&p, number(&input)?).await?;
    Ok(summary_value(&p, &pr))
}
async fn checks(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    Ok(
        json!({"state":pr_state(&pr),"checks":fetch_checks(&p,n).await?,"workflowApprovalsRequired":0}),
    )
}

fn gql_actor(v: Option<&Value>) -> Value {
    v.map_or(Value::Null, |a| json!({"login":a.get("login").cloned().unwrap_or(Value::Null),"name":a.get("name").cloned().unwrap_or(Value::Null),"avatarUrl":a.get("avatarUrl").or_else(||a.get("avatar_url")).cloned().unwrap_or(Value::Null),"isBot":false}))
}
fn gql_comment(v: &Value) -> Value {
    json!({"id":v.get("id").cloned().unwrap_or(Value::Null),"author":gql_actor(v.get("author")),"body":v.get("body").and_then(Value::as_str).unwrap_or_default(),"createdAt":v.get("createdAt").cloned().unwrap_or_else(||json!(iso_now())),"editedAt":v.get("updatedAt").cloned().unwrap_or(Value::Null),"url":v.get("url").cloned().unwrap_or(Value::Null)})
}
fn gql_thread(v: &Value) -> Value {
    let comments = v
        .get("comments")
        .and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(gql_comment)
        .collect::<Vec<_>>();
    json!({"id":v.get("id").cloned().unwrap_or(Value::Null),"path":v.get("path").cloned().unwrap_or(Value::Null),"line":v.get("line").cloned().unwrap_or(Value::Null),"side":if v.get("side").and_then(Value::as_str)==Some("LEFT"){"left"}else{"right"},"isResolved":v.get("isResolved").and_then(Value::as_bool).unwrap_or(false),"isOutdated":v.get("isOutdated").and_then(Value::as_bool).unwrap_or(false),"comments":comments})
}
async fn threads(p: &ProjectContext, n: u64) -> Result<Vec<Value>, RpcFailure> {
    let mut x = p.repository.split('/');
    let q = r"query($owner:String!,$repo:String!,$number:Int!){repository(owner:$owner,name:$repo){pullRequest(number:$number){reviewThreads(first:100){nodes{id path line side isResolved isOutdated comments(first:100){nodes{id databaseId body createdAt updatedAt url author{login name avatarUrl}}}}}}}}";
    let data = forge_graphql(&p.host, q, json!({"owner":x.next().unwrap_or_default(),"repo":x.next().unwrap_or_default(),"number":n}), "activity").await.map_err(|e| forge("activity", e))?;
    Ok(data
        .pointer("/repository/pullRequest/reviewThreads/nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(gql_thread)
        .collect())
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
        comments.extend(r.body.as_array().into_iter().flatten().map(|c| json!({"id":c.get("id").and_then(Value::as_u64).map(|x|x.to_string()).unwrap_or_default(),"kind":kind,"author":actor(c.get("user")),"body":c.get("body").and_then(Value::as_str).unwrap_or_default(),"createdAt":c.get("created_at").or_else(||c.get("submitted_at")).cloned().unwrap_or(Value::Null),"editedAt":c.get("updated_at").cloned().unwrap_or(Value::Null),"url":c.get("html_url").cloned().unwrap_or(Value::Null),"path":Value::Null,"reviewState":c.get("state").cloned().unwrap_or(Value::Null)})));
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
    let commits = commits_r.body.as_array().into_iter().flatten().map(|c| json!({"oid":c.get("sha").cloned().unwrap_or(Value::Null),"messageHeadline":c.pointer("/commit/message").and_then(Value::as_str).unwrap_or_default().lines().next().unwrap_or_default(),"committedDate":c.pointer("/commit/committer/date").cloned().unwrap_or_else(||json!(iso_now())),"authors":[actor(c.get("author"))]})).collect::<Vec<_>>();
    Ok(
        json!({"author":actor(pr.get("user")),"reviewers":detail_value(&p,&pr,None).get("reviewers").cloned().unwrap_or(Value::Null),"comments":comments,"commentCount":pr.get("comments").and_then(Value::as_u64).unwrap_or(0)+pr.get("review_comments").and_then(Value::as_u64).unwrap_or(0),"commentsTruncated":false,"reviewThreads":threads(&p,n).await.unwrap_or_default(),"commits":commits,"reactions":[]}),
    )
}

#[allow(clippy::items_after_statements)]
async fn diff_file_contents(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let n = number(&input)?;
    let pr = fetch_pr(&p, n).await?;
    let change = input
        .get("changeType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let oldp = opt_text(&input, "oldPath").unwrap_or_default();
    let newp = opt_text(&input, "newPath").unwrap_or_default();
    if oldp.contains('\0') || newp.contains('\0') || oldp.starts_with('-') || newp.starts_with('-')
    {
        return Err(err("diffFileContents", "The file path is invalid."));
    }
    async fn content(p: &ProjectContext, path: &str, rev: &str) -> Result<String, RpcFailure> {
        if path.is_empty() || rev.is_empty() {
            return Ok(String::new());
        }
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
        .map_err(|e| forge("diffFileContents", e))?;
        let encoded = r
            .body
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .replace('\n', "");
        Ok(String::from_utf8_lossy(
            &base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .unwrap_or_default(),
        )
        .into_owned())
    }
    let base = pr
        .pointer("/base/sha")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let head = opt_text(&input, "commit")
        .or_else(|| {
            pr.pointer("/head/sha")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    Ok(
        json!({"oldContents":if change=="new"{String::new()}else{content(&p,&oldp,base).await?},"newContents":if change=="deleted"{String::new()}else{content(&p,&newp,&head).await?}}),
    )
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
async fn routing_identity(input: Value) -> Result<Value, RpcFailure> {
    let host = validate_host(&opt_text(&input, "host").unwrap_or_default())
        .map_err(|e| forge("routingIdentity", e))?;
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
        "delete-branch" => {
            let branch = pr
                .pointer("/head/ref")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if branch.is_empty() || branch.starts_with('-') {
                return Err(err("runAction", "The head branch is invalid."));
            }
            let encoded = branch
                .split('/')
                .map(encode_segment)
                .collect::<Vec<_>>()
                .join("/");
            forge_request(
                "DELETE",
                &p.host,
                &repo_path(&p.repository, &format!("/git/refs/heads/{encoded}")),
                &[],
                None,
                "runAction",
            )
            .await
            .map_err(|e| forge("runAction", e))?;
        }
        "update-branch" => {
            forge_request("PUT",&p.host,&repo_path(&p.repository,&format!("/pulls/{n}/update-branch")),&[],Some(json!({"expected_head_sha":pr.pointer("/head/sha").cloned().unwrap_or(Value::Null)})),"runAction").await.map_err(|e|forge("runAction",e))?;
        }
        "enable-auto-merge" | "disable-auto-merge" => {
            let mutation = if action == "enable-auto-merge" {
                "enablePullRequestAutoMerge"
            } else {
                "disablePullRequestAutoMerge"
            };
            let extra = if action == "enable-auto-merge" {
                ",mergeMethod:MERGE"
            } else {
                ""
            };
            let q = format!(
                "mutation($id:ID!){{{mutation}(input:{{pullRequestId:$id{extra}}}){{clientMutationId}}}}"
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
        "approve-workflows" => {
            let r = forge_request(
                "GET",
                &p.host,
                &repo_path(&p.repository, "/actions/runs"),
                &[("event", "pull_request".into()), ("per_page", "30".into())],
                None,
                "runAction",
            )
            .await
            .map_err(|e| forge("runAction", e))?;
            for run in r
                .body
                .get("workflow_runs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if run.get("status").and_then(Value::as_str) == Some("waiting")
                    && let Some(id) = run.get("id").and_then(Value::as_u64)
                {
                    let _ = forge_request(
                        "POST",
                        &p.host,
                        &repo_path(&p.repository, &format!("/actions/runs/{id}/approve")),
                        &[],
                        Some(json!({})),
                        "runAction",
                    )
                    .await;
                }
            }
        }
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
async fn update_comment(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let id = opt_text(&input, "commentId")
        .ok_or_else(|| err("updateComment", "The comment id is invalid."))?;
    if id.starts_with('-') {
        return Err(err("updateComment", "The comment id is invalid."));
    }
    let kind = input
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let suffix = match kind {
        "issue-comment" => format!("/issues/comments/{}", encode_segment(&id)),
        "review-comment" => format!("/pulls/comments/{}", encode_segment(&id)),
        _ => return Err(err("updateComment", "The comment kind is invalid.")),
    };
    forge_request(
        "PATCH",
        &p.host,
        &repo_path(&p.repository, &suffix),
        &[],
        Some(json!({"body":input.get("body").and_then(Value::as_str).unwrap_or_default()})),
        "updateComment",
    )
    .await
    .map_err(|e| forge("updateComment", e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn submit_review(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    if let Some(expected) = opt_text(&input, "expectedHeadSha") {
        let pr = fetch_pr(&p, number(&input)?).await?;
        if pr.pointer("/head/sha").and_then(Value::as_str) != Some(expected.as_str()) {
            return Err(err(
                "submitReview",
                "The pull request head changed before the review ran.",
            ));
        }
    }
    let verdict = input
        .get("verdict")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let event = match verdict {
        "comment" => "COMMENT",
        "approve" => "APPROVE",
        "request-changes" => "REQUEST_CHANGES",
        _ => return Err(err("submitReview", "The review verdict is invalid.")),
    };
    let comments = input
        .get("comments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|draft| {
            let path = draft.get("path").and_then(Value::as_str)?;
            if path.starts_with('-') {
                return None;
            }
            let position = draft.get("position")?;
            let (line, side) = match position.get("kind").and_then(Value::as_str) {
                Some("deleted") => (position.get("oldLine").and_then(Value::as_u64)?, "LEFT"),
                Some("context") if position.get("side").and_then(Value::as_str) == Some("left") => {
                    (position.get("oldLine").and_then(Value::as_u64)?, "LEFT")
                }
                Some("added" | "context") => {
                    (position.get("newLine").and_then(Value::as_u64)?, "RIGHT")
                }
                _ => return None,
            };
            Some(json!({
                "path": path,
                "line": line,
                "side": side,
                "body": draft.get("body").and_then(Value::as_str).unwrap_or_default(),
            }))
        })
        .collect::<Vec<_>>();
    forge_request("POST",&p.host,&repo_path(&p.repository,&format!("/pulls/{}/reviews",number(&input)?)),&[],Some(json!({"event":event,"body":input.get("body").and_then(Value::as_str).unwrap_or_default(),"comments":comments})),"submitReview").await.map_err(|e|forge("submitReview",e))?;
    publish_refresh(ctx.paths.db_path.clone());
    Ok(Value::Null)
}
async fn thread_comments(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
    let p = project(&ctx, &input).await?;
    let id = opt_text(&input, "threadId")
        .ok_or_else(|| err("threadComments", "The thread id is invalid."))?;
    let q = r"query($id:ID!,$cursor:String){node(id:$id){... on PullRequestReviewThread{comments(first:100,after:$cursor){nodes{id body createdAt updatedAt url author{login name avatarUrl}} pageInfo{hasNextPage endCursor}}}}}";
    let data = forge_graphql(
        &p.host,
        q,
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
        .map(gql_comment)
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
    if body.trim().is_empty() {
        return Err(err("replyToThread", "The reply body is empty."));
    }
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
    let subject = match opt_text(&input, "subjectId") {
        Some(s) => s,
        None => fetch_pr(&p, number(&input)?)
            .await?
            .get("node_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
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
            async move { $fun(ctx, payload).await }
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
    router = router.typed_unary(
        "pullRequests.routingIdentity",
        |_c, payload: Value| async move { routing_identity(payload).await },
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
