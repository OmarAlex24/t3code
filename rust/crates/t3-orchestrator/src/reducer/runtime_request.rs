//! `runtime-request.respond`: resolves a pending runtime request and plans the provider effect
//! that delivers the decision, porting the TS live-approval path of
//! `Orchestrator.dispatchRuntimeRequestRespond`.

use serde_json::{Map, Value};

use super::{
    Envelope, OrchestratorError, Plan, array_field, dispatch_error, object_field, str_field,
};

/// Plans one live approval response: the request must exist, be `pending` and be resumable, and
/// the plan resolves it, settles its node and turn item, then enqueues the provider effect.
// One planner mirrors `dispatchRuntimeRequestRespond` step for step, so it stays in one piece.
#[allow(clippy::too_many_lines)]
pub(crate) fn respond(
    plan: &mut Plan<'_>,
    projection: &Map<String, Value>,
    command: &Map<String, Value>,
) -> Result<(), OrchestratorError> {
    let thread_id = str_field(command, "threadId")?;
    let command_id = str_field(command, "commandId")?;
    let request_id = str_field(command, "requestId")?;
    let requests: Vec<&Map<String, Value>> = array_field(projection, "runtimeRequests")?
        .iter()
        .filter_map(Value::as_object)
        .collect();
    let Some(request) = requests
        .iter()
        .find(|request| request.get("id").and_then(Value::as_str) == Some(request_id))
        .copied()
    else {
        return Err(dispatch_error(
            command,
            format!("Runtime request {request_id} was not found."),
        ));
    };
    let status = request
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if status != "pending" {
        return Err(dispatch_error(
            command,
            format!("Runtime request {request_id} is {status}."),
        ));
    }
    let capability = object_field(request, "responseCapability")?;
    match str_field(capability, "type")? {
        "not_resumable" => {
            let reason = capability
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(dispatch_error(command, reason.to_owned()));
        }
        "message" => {
            return Err(dispatch_error(
                command,
                "Message-based runtime requests are not supported yet.".into(),
            ));
        }
        "live" => {}
        other => {
            return Err(dispatch_error(
                command,
                format!("Runtime request capability `{other}` is not supported yet."),
            ));
        }
    }
    if command.contains_key("feedback") {
        return Err(dispatch_error(
            command,
            "Feedback is not supported yet.".into(),
        ));
    }
    if request.get("kind").and_then(Value::as_str) == Some("user_input")
        && command.contains_key("answers")
    {
        return Err(dispatch_error(
            command,
            "User input answers are not supported yet.".into(),
        ));
    }
    let provider_session_id = capability
        .get("providerSessionId")
        .cloned()
        .unwrap_or(Value::Null);
    let session = if provider_session_id.is_null() {
        None
    } else {
        array_field(projection, "providerSessions")?
            .iter()
            .filter_map(Value::as_object)
            .find(|session| {
                session.get("id").and_then(Value::as_str) == provider_session_id.as_str()
            })
    };
    if !provider_session_id.is_null() && session.is_none() {
        let session_id = provider_session_id.as_str().unwrap_or_default();
        return Err(dispatch_error(
            command,
            format!("Provider session {session_id} was not found."),
        ));
    }
    let decision = command.get("decision").and_then(Value::as_str);
    let resolved_status = match decision {
        Some("decline" | "cancel") => "cancelled",
        _ => "completed",
    };
    let now = plan.now().to_owned();
    let mut resolved_request = request.clone();
    resolved_request.insert("status".into(), Value::from("resolved"));
    resolved_request.insert("resolvedAt".into(), Value::from(now.clone()));
    if let Some(decision) = decision {
        resolved_request.insert("decision".into(), Value::from(decision));
    }

    // The response context: the request's node and its approval turn item, like
    // `ProjectionStore.getRuntimeResponseContext`.
    let request_node_id = request
        .get("nodeId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let request_node = array_field(projection, "nodes")?
        .iter()
        .filter_map(Value::as_object)
        .find(|node| node.get("id").and_then(Value::as_str) == Some(request_node_id));
    let approval_item = array_field(projection, "turnItems")?
        .iter()
        .filter_map(Value::as_object)
        .filter(|item| {
            item.get("nodeId").and_then(Value::as_str) == Some(request_node_id)
                && matches!(
                    item.get("type").and_then(Value::as_str),
                    Some("approval_request" | "user_input_request")
                )
                && item.get("requestId").and_then(Value::as_str) == Some(request_id)
        })
        .min_by_key(|item| item.get("ordinal").and_then(Value::as_i64))
        .cloned();

    let session_driver = session.and_then(|found| found.get("driver").and_then(Value::as_str));
    let session_instance =
        session.and_then(|found| found.get("providerInstanceId").and_then(Value::as_str));
    let request_run_id = request_node
        .and_then(|node| node.get("runId"))
        .and_then(Value::as_str);
    let mut envelope = Envelope {
        thread_id,
        run_id: request_run_id,
        node_id: Some(request_node_id),
        driver: session_driver,
        provider_instance_id: session_instance,
    };
    plan.emit(
        &envelope,
        "runtime-request.updated",
        Value::Object(resolved_request),
    )?;
    if let Some(node) = request_node {
        let mut payload = node.clone();
        payload.insert("status".into(), Value::from(resolved_status));
        payload.insert("completedAt".into(), Value::from(now.clone()));
        envelope.node_id = node.get("id").and_then(Value::as_str);
        envelope.run_id = node.get("runId").and_then(Value::as_str);
        plan.emit(&envelope, "node.updated", Value::Object(payload))?;
    }
    if let Some(item) = approval_item.as_ref() {
        let mut payload = item.clone();
        payload.insert("status".into(), Value::from(resolved_status));
        payload.insert("completedAt".into(), Value::from(now.clone()));
        payload.insert("updatedAt".into(), Value::from(now.clone()));
        envelope.node_id = item.get("nodeId").and_then(Value::as_str);
        envelope.run_id = item.get("runId").and_then(Value::as_str);
        plan.emit(&envelope, "turn-item.updated", Value::Object(payload))?;
    }
    if provider_session_id.is_null() {
        return Ok(());
    }
    let mut effect_request = Map::new();
    effect_request.insert("type".into(), Value::from("runtime-request.respond"));
    effect_request.insert("providerSessionId".into(), provider_session_id);
    effect_request.insert("requestId".into(), Value::from(request_id));
    if let Some(decision) = decision {
        effect_request.insert("decision".into(), Value::from(decision));
    }
    plan.enqueue_with_id(
        format!("effect:{command_id}:runtime-request.respond:{request_id}"),
        command_id,
        thread_id,
        effect_request,
    )
}
#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::{OrchestratorError, ReducerContext, ThreadState, decide};

    fn context() -> ReducerContext {
        ReducerContext {
            now: "2026-01-01T00:01:00.000Z".to_owned(),
            event_ids: (1..=3).map(|index| format!("event:{index}")).collect(),
            effect_ids: vec!["effect:1".to_owned()],
            provider_drivers: std::collections::BTreeMap::default(),
            workspace_cwd: Some("/workspace".to_owned()),
        }
    }

    /// A projection holding one pending live approval request `req-1` with its node and item.
    // Callers build the capability inline, so taking it by value keeps each case one expression.
    #[allow(clippy::needless_pass_by_value)]
    fn projection(capability: Value, status: &str) -> Value {
        json!({
            "thread": { "id": "t1", "archivedAt": null, "deletedAt": null },
            "runs": [],
            "attempts": [],
            "nodes": [{
                "id": "node:approval:req-1",
                "threadId": "t1",
                "runId": "r1",
                "kind": "approval_request",
                "status": "waiting"
            }],
            "providerSessions": [{
                "id": "provider-session:1",
                "driver": "devReplay",
                "providerInstanceId": "devReplay"
            }],
            "runtimeRequests": [{
                "id": "req-1",
                "nodeId": "node:approval:req-1",
                "providerTurnId": "turn-1",
                "kind": "command",
                "status": status,
                "responseCapability": capability,
                "createdAt": "2026-01-01T00:00:59.000Z",
                "resolvedAt": null
            }],
            "turnItems": [{
                "id": "item:approval:req-1",
                "threadId": "t1",
                "runId": "r1",
                "nodeId": "node:approval:req-1",
                "type": "approval_request",
                "requestId": "req-1",
                "status": "waiting",
                "ordinal": 1
            }],
        })
    }

    fn live() -> Value {
        json!({ "type": "live", "providerSessionId": "provider-session:1" })
    }

    fn respond(projection: &Value, command: &Value) -> Result<Vec<Value>, OrchestratorError> {
        decide(
            &ThreadState {
                thread: projection.as_object().cloned(),
            },
            command,
            &context(),
        )
        .map(|decision| decision.events)
    }

    fn respond_decision(
        projection: &Value,
        command: &Value,
    ) -> Result<Vec<Value>, OrchestratorError> {
        decide(
            &ThreadState {
                thread: projection.as_object().cloned(),
            },
            command,
            &context(),
        )
        .map(|decision| decision.effects)
    }

    fn respond_command(request_id: &str, decision: &str) -> Value {
        json!({
            "type": "runtime-request.respond",
            "commandId": "cmd-1",
            "threadId": "t1",
            "requestId": request_id,
            "decision": decision,
        })
    }

    fn cause(error: &OrchestratorError) -> String {
        match error {
            OrchestratorError::Dispatch { cause, .. } => cause.clone(),
            other => other.receipt_error(),
        }
    }

    #[test]
    fn an_accept_resolves_the_request_node_item_and_enqueues_the_effect() {
        let projection = projection(live(), "pending");
        let events = respond(&projection, &respond_command("req-1", "accept"))
            .expect("case an accept resolves the pending request");
        assert_eq!(events.len(), 3, "case {events:?}");
        assert_eq!(events[0]["type"], json!("runtime-request.updated"));
        assert_eq!(events[0]["payload"]["status"], json!("resolved"));
        assert_eq!(events[0]["payload"]["decision"], json!("accept"));
        assert_eq!(
            events[0]["payload"]["resolvedAt"],
            json!("2026-01-01T00:01:00.000Z")
        );
        assert_eq!(events[0]["driver"], json!("devReplay"));
        assert_eq!(events[0]["providerInstanceId"], json!("devReplay"));
        assert_eq!(events[1]["type"], json!("node.updated"));
        assert_eq!(events[1]["payload"]["status"], json!("completed"));
        assert_eq!(
            events[1]["payload"]["completedAt"],
            json!("2026-01-01T00:01:00.000Z")
        );
        assert_eq!(events[2]["type"], json!("turn-item.updated"));
        assert_eq!(events[2]["payload"]["status"], json!("completed"));
        assert_eq!(
            events[2]["payload"]["updatedAt"],
            json!("2026-01-01T00:01:00.000Z")
        );

        let effects = respond_decision(&projection, &respond_command("req-1", "accept"))
            .expect("case the accept plans one effect");
        assert_eq!(effects.len(), 1, "case {effects:?}");
        assert_eq!(
            effects[0]["id"],
            json!("effect:cmd-1:runtime-request.respond:req-1")
        );
        assert_eq!(
            effects[0]["request"],
            json!({
                "type": "runtime-request.respond",
                "providerSessionId": "provider-session:1",
                "requestId": "req-1",
                "decision": "accept",
            })
        );
    }

    #[test]
    fn a_decline_cancels_the_node_and_item() {
        let projection = projection(live(), "pending");
        let events = respond(&projection, &respond_command("req-1", "decline"))
            .expect("case a decline resolves the pending request");
        assert_eq!(events[1]["payload"]["status"], json!("cancelled"));
        assert_eq!(events[2]["payload"]["status"], json!("cancelled"));
        assert_eq!(events[0]["payload"]["decision"], json!("decline"));
    }

    #[test]
    fn a_missing_request_is_refused_with_the_ts_cause() {
        let projection = projection(live(), "pending");
        let error = respond(&projection, &respond_command("req-missing", "accept"))
            .expect_err("case a missing request is refused");
        assert_eq!(cause(&error), "Runtime request req-missing was not found.");
    }

    #[test]
    fn a_resolved_request_is_refused_with_its_status() {
        let projection = projection(live(), "resolved");
        let error = respond(&projection, &respond_command("req-1", "accept"))
            .expect_err("case a resolved request is refused");
        assert_eq!(cause(&error), "Runtime request req-1 is resolved.");
    }

    #[test]
    fn a_not_resumable_request_is_refused_with_its_reason() {
        let capability =
            json!({ "type": "not_resumable", "reason": "The provider session expired." });
        let projection = projection(capability, "pending");
        let error = respond(&projection, &respond_command("req-1", "accept"))
            .expect_err("case a not_resumable request is refused");
        assert_eq!(cause(&error), "The provider session expired.");
    }

    #[test]
    fn a_message_request_is_not_supported_yet() {
        let projection = projection(json!({ "type": "message" }), "pending");
        let error = respond(&projection, &respond_command("req-1", "accept"))
            .expect_err("case a message request is refused");
        assert_eq!(
            cause(&error),
            "Message-based runtime requests are not supported yet."
        );
    }

    #[test]
    fn feedback_is_not_supported_yet() {
        let projection = projection(live(), "pending");
        let mut command = respond_command("req-1", "decline");
        command["feedback"] = json!("use a safer command");
        let error = respond(&projection, &command).expect_err("case feedback is refused");
        assert_eq!(cause(&error), "Feedback is not supported yet.");
    }
}
