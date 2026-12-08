//! `orchestration.launchThread`, the call the web composer sends a new thread's first message
//! with (`ThreadLaunchService.launch`). This port launches into the project root only: it commits
//! `thread.create`, then the initial `message.dispatch`, through the same dispatch path as
//! `orchestration.dispatchCommand`, and answers the thread projection. Worktree preparation,
//! managed folders, attachments and thread reuse are refused with `OrchestrationV2ThreadLaunchError`.

use std::sync::Arc;

use serde_json::{Map, Value, json};
use t3_contracts::orchestration_v2::commands::OrchestrationV2Command;
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::bootstrap::uuid_v4;
use crate::handlers::{ServerContext, dispatch_command, load_projection};

/// `orchestration.launchThread`.
pub const ORCHESTRATION_LAUNCH_THREAD: &str = "orchestration.launchThread";

/// The `OrchestrationV2ThreadLaunchError` the RPC fails with.
fn launch_error(input: &Map<String, Value>, message: &str) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2ThreadLaunchError",
        "commandId": input.get("commandId").cloned().unwrap_or(Value::Null),
        "projectId": input.get("projectId").cloned().unwrap_or(Value::Null),
        "message": message,
    }))
}

/// A dispatch failure re-tagged as the launch error, keeping its detail as the cause.
fn launch_failure(input: &Map<String, Value>, step: &str, failure: &RpcFailure) -> RpcFailure {
    let detail = match failure {
        RpcFailure::Fail(value) | RpcFailure::Die(value) => value.clone(),
    };
    let mut error = match launch_error(input, &format!("Thread launch failed to {step}.")) {
        RpcFailure::Fail(Value::Object(map)) => map,
        _ => Map::new(),
    };
    error.insert("cause".to_owned(), detail);
    RpcFailure::Fail(Value::Object(error))
}

/// Normalizes a command through the typed contract, exactly as `dispatchCommand` decodes it.
fn decoded(input: &Map<String, Value>, command: Value) -> Result<Value, RpcFailure> {
    serde_json::from_value::<OrchestrationV2Command>(command)
        .and_then(|command| serde_json::to_value(&command))
        .map_err(|error| launch_error(input, &format!("The launch command is invalid: {error}")))
}

fn copy(target: &mut Map<String, Value>, source: &Map<String, Value>, keys: &[&str]) {
    for key in keys {
        if let Some(value) = source.get(*key) {
            target.insert((*key).to_owned(), value.clone());
        }
    }
}

/// Refuses the launches this port does not support yet.
fn refuse_unsupported(input: &Map<String, Value>) -> Result<(), RpcFailure> {
    if input.get("reuseExistingThread").and_then(Value::as_bool) == Some(true) {
        return Err(launch_error(
            input,
            "Reusing an existing thread is not supported by this server yet.",
        ));
    }
    let strategy = input
        .get("workspaceStrategy")
        .and_then(|strategy| strategy.get("type"))
        .and_then(Value::as_str);
    if strategy != Some("root") {
        return Err(launch_error(
            input,
            "This server launches threads in the project root only.",
        ));
    }
    if input
        .get("initialMessage")
        .and_then(|message| message.get("attachments"))
        .and_then(Value::as_array)
        .is_some_and(|attachments| !attachments.is_empty())
    {
        return Err(launch_error(
            input,
            "Attachments are not supported by this server yet.",
        ));
    }
    Ok(())
}

fn creation_source(input: &Map<String, Value>) -> Value {
    input
        .get("creationSource")
        .cloned()
        .unwrap_or(Value::from("web"))
}

/// The `thread.create` the launch claims the thread with.
fn create_command(input: &Map<String, Value>, command_id: &str, thread_id: &str) -> Value {
    let mut create = Map::new();
    create.insert("type".to_owned(), Value::from("thread.create"));
    create.insert("commandId".to_owned(), Value::from(command_id));
    create.insert("threadId".to_owned(), Value::from(thread_id));
    copy(
        &mut create,
        input,
        &[
            "projectId",
            "title",
            "modelSelection",
            "runtimeMode",
            "interactionMode",
        ],
    );
    let branch = input
        .get("workspaceStrategy")
        .and_then(|strategy| strategy.get("branch"))
        .cloned()
        .unwrap_or(Value::Null);
    create.insert("branch".to_owned(), branch);
    create.insert("worktreePath".to_owned(), Value::Null);
    create.insert("createdBy".to_owned(), Value::from("user"));
    create.insert("creationSource".to_owned(), creation_source(input));
    Value::Object(create)
}

/// The initial `message.dispatch`; the thread was just created with the launch's model
/// selection, so the message keeps it.
fn message_command(
    input: &Map<String, Value>,
    initial: &Map<String, Value>,
    command_id: &str,
    thread_id: &str,
) -> Result<Value, RpcFailure> {
    let message_id = match initial.get("messageId").and_then(Value::as_str) {
        Some(message_id) => message_id.to_owned(),
        None => format!(
            "message:{}",
            uuid_v4().map_err(|error| launch_error(input, &error.to_string()))?
        ),
    };
    let mut message = Map::new();
    message.insert("type".to_owned(), Value::from("message.dispatch"));
    message.insert("createdBy".to_owned(), Value::from("user"));
    message.insert("creationSource".to_owned(), creation_source(input));
    message.insert(
        "commandId".to_owned(),
        Value::from(format!("{command_id}:initial-message")),
    );
    message.insert("threadId".to_owned(), Value::from(thread_id));
    message.insert("messageId".to_owned(), Value::from(message_id));
    copy(&mut message, initial, &["text", "attachments", "context"]);
    message.insert(
        "dispatchMode".to_owned(),
        json!({ "type": "start_immediately" }),
    );
    Ok(Value::Object(message))
}

/// Whether `project_id` names a project the projection still holds, i.e. one that was not deleted.
async fn project_is_active(ctx: &ServerContext, project_id: &str) -> Result<bool, RpcFailure> {
    let owned = project_id.to_owned();
    ctx.pool
        .read(move |conn| {
            t3_sqlite::queries::projects::read_project_row(conn, &owned).map(|row| {
                row.is_some_and(|row| matches!(row.get("deletedAt"), None | Some(Value::Null)))
            })
        })
        .await
        .map_err(|error| launch_error_generic(&error.to_string()))
}

/// A failure that has no launch input to echo yet.
fn launch_error_generic(message: &str) -> RpcFailure {
    RpcFailure::Fail(json!({
        "_tag": "OrchestrationV2ThreadLaunchError",
        "message": message,
    }))
}

pub(crate) async fn launch_thread(
    ctx: Arc<ServerContext>,
    input: Value,
) -> Result<Value, RpcFailure> {
    let Value::Object(input) = input else {
        return Err(RpcFailure::Fail(json!({
            "_tag": "OrchestrationV2ThreadLaunchError",
            "message": "The launch input is not an object.",
        })));
    };
    refuse_unsupported(&input)?;
    let command_id = input
        .get("commandId")
        .and_then(Value::as_str)
        .ok_or_else(|| launch_error(&input, "The launch has no commandId."))?
        .to_owned();
    let thread_id = match input.get("threadId").and_then(Value::as_str) {
        Some(thread_id) => thread_id.to_owned(),
        None => uuid_v4().map_err(|error| launch_error(&input, &error.to_string()))?,
    };

    // Nothing commits before both commands are known good: a rejected launch leaves no thread.
    let project_id = input
        .get("projectId")
        .and_then(Value::as_str)
        .ok_or_else(|| launch_error(&input, "The launch has no projectId."))?;
    if !project_is_active(&ctx, project_id).await? {
        return Err(launch_error(
            &input,
            &format!("The project {project_id} does not exist."),
        ));
    }
    let create = decoded(&input, create_command(&input, &command_id, &thread_id))?;
    let message = match input.get("initialMessage") {
        None => None,
        Some(Value::Object(initial)) => Some(decoded(
            &input,
            message_command(&input, initial, &command_id, &thread_id)?,
        )?),
        Some(_) => {
            return Err(launch_error(
                &input,
                "The launch initialMessage is not an object.",
            ));
        }
    };

    let created = dispatch_command(&ctx, &create)
        .await
        .map_err(|failure| launch_failure(&input, "create the thread", &failure))?;
    let mut sequence = created.get("sequence").cloned();
    if let Some(message) = message {
        let accepted = dispatch_command(&ctx, &message)
            .await
            .map_err(|failure| launch_failure(&input, "dispatch the initial message", &failure))?;
        sequence = accepted.get("sequence").cloned();
    }

    let projection = load_projection(&ctx, &thread_id)
        .await
        .map_err(|failure| launch_failure(&input, "read the thread", &failure))?;
    let mut result = Map::new();
    result.insert("threadId".to_owned(), Value::from(thread_id));
    result.insert("projection".to_owned(), projection);
    result.insert("resumed".to_owned(), Value::Bool(false));
    if let Some(sequence) = sequence {
        result.insert("sequence".to_owned(), sequence);
    }
    Ok(Value::Object(result))
}

/// Adds `orchestration.launchThread` to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let launch_ctx = Arc::clone(ctx);
    router.typed_unary(
        ORCHESTRATION_LAUNCH_THREAD,
        move |_context, input: Value| launch_thread(Arc::clone(&launch_ctx), input),
    )
}

#[cfg(test)]
mod tests {
    // reason: these tests drive the launch handler against a fresh database.
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use serde_json::{Value, json};

    use crate::handlers::PROJECTS_MUTATE;
    use crate::test_support::{call, test_context};

    use super::launch_thread;
    use std::sync::Arc;

    /// A launch input the contract accepts, for `thread_id` in `project_id`.
    fn launch_input(project_id: &str, thread_id: &str, text: &Value) -> Value {
        json!({
            "commandId": "launch-command-1",
            "threadId": thread_id,
            "projectId": project_id,
            "title": "Launched thread",
            "modelSelection": { "instanceId": "codex" },
            "runtimeMode": "approval-required",
            "interactionMode": "default",
            "workspaceStrategy": { "type": "root" },
            "initialMessage": { "text": text, "attachments": [] },
        })
    }

    /// A project the projection holds, so a launch may name it.
    async fn create_project(ctx: &Arc<crate::handlers::ServerContext>, project_id: &str) {
        let router = crate::handlers::rpc_router(ctx);
        call(
            &router,
            PROJECTS_MUTATE,
            json!({
                "type": "project.create",
                "commandId": format!("project-command-{project_id}"),
                "projectId": project_id,
                "title": "Project",
                "workspaceRoot": format!("/tmp/{project_id}"),
            }),
        )
        .await
        .expect("the project is created");
    }

    /// The events and command receipts stored for one launch attempt.
    async fn stored_rows(ctx: &Arc<crate::handlers::ServerContext>, thread_id: &str) -> (i64, i64) {
        let owned = thread_id.to_owned();
        ctx.pool
            .read(move |conn| {
                let events: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM orchestration_events WHERE stream_id = ?1",
                    rusqlite::params![&owned],
                    |row| row.get(0),
                )?;
                let receipts: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM orchestration_command_receipts WHERE aggregate_id = ?1",
                    rusqlite::params![&owned],
                    |row| row.get(0),
                )?;
                Ok((events, receipts))
            })
            .await
            .expect("count the launch rows")
    }

    /// The launch error a rejected launch answers.
    fn launch_failure(value: Result<Value, t3_rpc::server::RpcFailure>) -> Value {
        match value.expect_err("the launch is refused") {
            t3_rpc::server::RpcFailure::Fail(value) => value,
            t3_rpc::server::RpcFailure::Die(cause) => {
                panic!("case the launch fails with a Fail, got the die {cause}")
            }
        }
    }

    #[tokio::test]
    async fn a_launch_into_an_existing_project_commits_the_thread_and_its_message() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        create_project(&ctx, "project-1").await;
        let result = launch_thread(
            Arc::clone(&ctx),
            launch_input("project-1", "thread-1", &json!("Hello")),
        )
        .await
        .expect("the launch commits");
        assert_eq!(
            result["threadId"], "thread-1",
            "case the launch names the thread"
        );
        assert_eq!(
            result["projection"]["thread"]["projectId"], "project-1",
            "case the projection holds the project: {result}"
        );
        let (events, receipts) = stored_rows(&ctx, "thread-1").await;
        assert!(
            events >= 2,
            "case the create and the message committed: {events}"
        );
        assert!(
            receipts >= 2,
            "case both command receipts are stored: {receipts}"
        );
    }

    #[tokio::test]
    async fn a_launch_into_a_missing_project_leaves_no_thread_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        create_project(&ctx, "project-1").await;
        let failure = launch_failure(
            launch_thread(
                Arc::clone(&ctx),
                launch_input("project-absent", "thread-1", &json!("Hello")),
            )
            .await,
        );
        assert_eq!(
            failure["_tag"], "OrchestrationV2ThreadLaunchError",
            "case the launch error tag: {failure}"
        );
        assert_eq!(
            failure["projectId"], "project-absent",
            "case the error names the project: {failure}"
        );
        let (events, receipts) = stored_rows(&ctx, "thread-1").await;
        assert_eq!(events, 0, "case no event commits for an unknown project");
        assert_eq!(receipts, 0, "case no command receipt commits either");
    }

    #[tokio::test]
    async fn a_launch_with_a_malformed_initial_message_leaves_no_thread_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        create_project(&ctx, "project-1").await;
        let mut checked = 0;
        for (name, text) in [("a non-string text", json!(42))] {
            let failure = launch_failure(
                launch_thread(
                    Arc::clone(&ctx),
                    launch_input("project-1", "thread-1", &text),
                )
                .await,
            );
            assert_eq!(
                failure["_tag"], "OrchestrationV2ThreadLaunchError",
                "case {name}: {failure}"
            );
            let (events, receipts) = stored_rows(&ctx, "thread-1").await;
            assert_eq!(events, 0, "case {name} commits no event");
            assert_eq!(receipts, 0, "case {name} commits no receipt");
            checked += 1;
        }
        // A message the contract has no `text` for at all is malformed the same way.
        let no_text = json!({
            "commandId": "launch-command-1",
            "threadId": "thread-2",
            "projectId": "project-1",
            "title": "Launched thread",
            "modelSelection": { "instanceId": "codex" },
            "runtimeMode": "approval-required",
            "interactionMode": "default",
            "workspaceStrategy": { "type": "root" },
            "initialMessage": { "attachments": [] },
        });
        let failure = launch_failure(launch_thread(Arc::clone(&ctx), no_text).await);
        assert_eq!(
            failure["_tag"], "OrchestrationV2ThreadLaunchError",
            "case the message without text: {failure}"
        );
        let (events, receipts) = stored_rows(&ctx, "thread-2").await;
        assert_eq!(events, 0, "case a message without text commits no event");
        assert_eq!(
            receipts, 0,
            "case a message without text commits no receipt"
        );
        checked += 1;
        assert_eq!(checked, 2, "case both malformed messages were checked");
    }
}
