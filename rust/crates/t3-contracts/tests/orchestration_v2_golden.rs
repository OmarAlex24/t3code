//! Golden parity tests for `contracts/orchestration_v2.json`.

use serde_json::Value;
use t3_contracts::orchestration_v2::{
    COMMAND_TAGS, DOMAIN_EVENT_TAGS, OrchestrationProjectShell, OrchestrationV2AppThread,
    OrchestrationV2Checkpoint, OrchestrationV2CheckpointFileSummary, OrchestrationV2Command,
    OrchestrationV2ConversationMessage, OrchestrationV2DomainEvent,
    OrchestrationV2OlderSettledThreads, OrchestrationV2ProviderTurn, OrchestrationV2Run,
    OrchestrationV2ShellSnapshot, OrchestrationV2ThreadDetailSnapshot,
    OrchestrationV2ThreadProjection, OrchestrationV2ThreadShell, OrchestrationV2TurnItem,
    TURN_ITEM_TAGS,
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
