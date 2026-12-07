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

async fn launch_thread(ctx: Arc<ServerContext>, input: Value) -> Result<Value, RpcFailure> {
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

    let create = decoded(&input, create_command(&input, &command_id, &thread_id))?;
    let created = dispatch_command(&ctx, &create)
        .await
        .map_err(|failure| launch_failure(&input, "create the thread", &failure))?;
    let mut sequence = created.get("sequence").cloned();
    if let Some(initial) = input.get("initialMessage").and_then(Value::as_object) {
        let message = message_command(&input, initial, &command_id, &thread_id)?;
        let message = decoded(&input, message)?;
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
