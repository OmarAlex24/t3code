//! Golden parity tests for `contracts/orchestration_v2.json`.

use serde_json::{Value, json};
use t3_contracts::orchestration_v2::{
    COMMAND_TAGS, CommandExecutionItem, DOMAIN_EVENT_TAGS, DynamicToolItem,
    OrchestrationProjectShell, OrchestrationV2AppThread, OrchestrationV2Checkpoint,
    OrchestrationV2CheckpointFileSummary, OrchestrationV2Command,
    OrchestrationV2ConversationMessage, OrchestrationV2DomainEvent,
    OrchestrationV2OlderSettledThreads, OrchestrationV2ProviderTurn, OrchestrationV2Run,
    OrchestrationV2ShellSnapshot, OrchestrationV2ThreadDetailSnapshot,
    OrchestrationV2ThreadProjection, OrchestrationV2ThreadShell, OrchestrationV2TurnItem,
    SubagentItem, TURN_ITEM_TAGS,
};
use t3_parity_harness::VectorReport;

fn golden() -> Value {
    t3_parity_harness::load_golden_json("contracts/orchestration_v2.json")
}

fn fixture_tags<'a>(golden: &'a Value, name: &str) -> Vec<&'a str> {
    golden["unions"][name]["tags"]
        .as_array()
        .expect("tags array")
        .iter()
        .map(|tag| tag.as_str().expect("string tag"))
        .collect()
}

#[test]
fn orchestration_v2_golden() {
    let golden = golden();
    let mut report = VectorReport::default();

    for section in ["schemas", "unions"] {
        for entry in golden[section]
            .as_object()
            .unwrap_or_else(|| panic!("{section} object"))
        {
            let name = entry.0.as_str();
            let value = entry.1;
            let checked = match name {
                "OrchestrationProjectShell" => {
                    t3_parity_harness::check_vectors::<OrchestrationProjectShell>(name, value)
                }
                "OrchestrationV2CheckpointFileSummary" => t3_parity_harness::check_vectors::<
                    OrchestrationV2CheckpointFileSummary,
                >(name, value),
                "OrchestrationV2Checkpoint" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2Checkpoint>(name, value)
                }
                "OrchestrationV2ConversationMessage" => t3_parity_harness::check_vectors::<
                    OrchestrationV2ConversationMessage,
                >(name, value),
                "OrchestrationV2ProviderTurn" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2ProviderTurn>(name, value)
                }
                "OrchestrationV2Run" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2Run>(name, value)
                }
                "OrchestrationV2AppThread" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2AppThread>(name, value)
                }
                "OrchestrationV2ThreadShell" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2ThreadShell>(name, value)
                }
                "OrchestrationV2OlderSettledThreads" => t3_parity_harness::check_vectors::<
                    OrchestrationV2OlderSettledThreads,
                >(name, value),
                "OrchestrationV2ShellSnapshot" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2ShellSnapshot>(name, value)
                }
                "OrchestrationV2ThreadProjection" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2ThreadProjection>(name, value)
                }
                "OrchestrationV2ThreadDetailSnapshot" => t3_parity_harness::check_vectors::<
                    OrchestrationV2ThreadDetailSnapshot,
                >(name, value),
                "OrchestrationV2TurnItem" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2TurnItem>(name, value)
                }
                "OrchestrationV2Command" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2Command>(name, value)
                }
                "OrchestrationV2DomainEvent" => {
                    t3_parity_harness::check_vectors::<OrchestrationV2DomainEvent>(name, value)
                }
                other => panic!("unmapped schema {other}"),
            };
            report.absorb(checked);
        }
    }
    report.assert_clean();
    assert!(
        report.checked >= 1900,
        "expected at least 1900 vectors, checked {}",
        report.checked
    );

    assert_eq!(
        TURN_ITEM_TAGS,
        fixture_tags(&golden, "OrchestrationV2TurnItem").as_slice()
    );
    assert_eq!(
        COMMAND_TAGS,
        fixture_tags(&golden, "OrchestrationV2Command").as_slice()
    );
    assert_eq!(
        DOMAIN_EVENT_TAGS,
        fixture_tags(&golden, "OrchestrationV2DomainEvent").as_slice()
    );
}

fn turn_item_base(kind: &str) -> Value {
    json!({
        "id": format!("item-{kind}"),
        "threadId": "thread-1",
        "runId": null,
        "nodeId": null,
        "providerThreadId": null,
        "providerTurnId": null,
        "nativeItemRef": null,
        "parentItemId": null,
        "ordinal": 0,
        "status": "completed",
        "title": null,
        "startedAt": null,
        "completedAt": null,
        "updatedAt": "2026-01-01T00:00:00.000Z",
        "type": kind,
    })
}

fn subagent_item_with_null_optionals() -> Value {
    let mut item = turn_item_base("subagent");
    item["subagentId"] = json!("node-subagent");
    item["origin"] = json!("app_owned");
    item["driver"] = json!("codex");
    item["providerInstanceId"] = json!("codex");
    item["childThreadId"] = json!(null);
    item["remoteChild"] = json!(null);
    item["prompt"] = json!("inspect the thread");
    item["progress"] = json!(null);
    item["result"] = json!(null);
    item["promptOmitted"] = json!(null);
    item["resultOmitted"] = json!(null);
    item
}

fn command_item_with_null_optionals() -> Value {
    let mut item = turn_item_base("command_execution");
    item["input"] = json!("echo hi");
    item["output"] = json!(null);
    item["exitCode"] = json!(null);
    item
}

#[test]
fn schema_optional_turn_item_fields_accept_wire_null_and_encode_as_absent() {
    let subagent: SubagentItem = serde_json::from_value(subagent_item_with_null_optionals())
        .expect("subagent null optional fields decode");
    assert!(subagent.remote_child.is_none());
    assert!(subagent.progress.is_none());
    assert!(subagent.prompt_omitted.is_none());
    assert!(subagent.result_omitted.is_none());
    let encoded = serde_json::to_value(&subagent).expect("subagent encodes");
    for key in ["remoteChild", "progress", "promptOmitted", "resultOmitted"] {
        assert!(
            !encoded.as_object().expect("object").contains_key(key),
            "{key} is omitted after decoding null"
        );
    }

    let command: CommandExecutionItem = serde_json::from_value(command_item_with_null_optionals())
        .expect("command null optional fields decode");
    assert!(command.output.is_none());
    assert!(command.exit_code.is_none());
    let encoded = serde_json::to_value(&command).expect("command encodes");
    assert!(!encoded.as_object().expect("object").contains_key("output"));
    assert!(
        !encoded
            .as_object()
            .expect("object")
            .contains_key("exitCode")
    );

    let mut dynamic = turn_item_base("dynamic_tool");
    dynamic["toolName"] = json!(null);
    dynamic["input"] = json!({ "query": "hi" });
    dynamic["output"] = json!(null);
    let dynamic: DynamicToolItem =
        serde_json::from_value(dynamic).expect("dynamic tool null output decodes");
    assert!(dynamic.output.is_none());
    let encoded = serde_json::to_value(&dynamic).expect("dynamic tool encodes");
    assert!(!encoded.as_object().expect("object").contains_key("output"));
}

#[test]
fn schema_optional_turn_item_fields_still_reject_wrong_types() {
    let mut subagent = subagent_item_with_null_optionals();
    subagent["progress"] = json!(123);
    assert!(
        serde_json::from_value::<SubagentItem>(subagent).is_err(),
        "a numeric progress is not a string"
    );
}

#[test]
fn schema_optional_key_checkpoint_files_total_still_rejects_wire_null() {
    let mut checkpoint = turn_item_base("checkpoint");
    checkpoint["checkpointId"] = json!("checkpoint-1");
    checkpoint["scopeId"] = json!("scope-1");
    checkpoint["files"] = json!([]);
    checkpoint["filesTotal"] = json!(null);
    assert!(
        serde_json::from_value::<t3_contracts::orchestration_v2::turn_items::CheckpointItem>(
            checkpoint
        )
        .is_err(),
        "filesTotal is optionalKey, so null is outside the contract"
    );
}

#[test]
fn thread_detail_snapshot_preserves_items_whose_optional_fields_are_wire_null() {
    let golden = golden();
    let mut snapshot =
        golden["schemas"]["OrchestrationV2ThreadDetailSnapshot"]["samples"][0]["input"].clone();
    snapshot["projection"]["turnItems"] = json!([
        subagent_item_with_null_optionals(),
        command_item_with_null_optionals(),
    ]);
    let decoded: OrchestrationV2ThreadDetailSnapshot =
        serde_json::from_value(snapshot).expect("snapshot decodes with null optional fields");
    assert_eq!(decoded.projection.turn_items.len(), 2);
    assert!(
        matches!(
            decoded.projection.turn_items[0],
            OrchestrationV2TurnItem::Subagent(_)
        ),
        "the subagent item is preserved, not dropped"
    );
    assert!(
        matches!(
            decoded.projection.turn_items[1],
            OrchestrationV2TurnItem::CommandExecution(_)
        ),
        "the command item is preserved, not dropped"
    );
}
