//! Golden parity tests for `contracts/orchestration_v2_full.json`.

use serde_json::Value;
use t3_contracts::orchestration_v2::{
    COMMAND_TAGS, DOMAIN_EVENT_TAGS, OrchestrationV2Command, OrchestrationV2DomainEvent,
    OrchestrationV2TurnItem, TURN_ITEM_TAGS,
};
use t3_parity_harness::VectorReport;

fn golden() -> Value {
    t3_parity_harness::load_golden_json("contracts/orchestration_v2_full.json")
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
fn orchestration_v2_full_golden() {
    let golden = golden();
    let mut report = VectorReport::default();

    for name in [
        "OrchestrationV2TurnItem",
        "OrchestrationV2DomainEvent",
        "OrchestrationV2Command",
    ] {
        let checked =
            match name {
                "OrchestrationV2TurnItem" => t3_parity_harness::check_vectors::<
                    OrchestrationV2TurnItem,
                >(name, &golden["unions"][name]),
                "OrchestrationV2DomainEvent" => t3_parity_harness::check_vectors::<
                    OrchestrationV2DomainEvent,
                >(name, &golden["unions"][name]),
                "OrchestrationV2Command" => t3_parity_harness::check_vectors::<
                    OrchestrationV2Command,
                >(name, &golden["unions"][name]),
                other => panic!("unmapped union {other}"),
            };
        report.absorb(checked);
    }
    report.assert_clean();
    assert!(
        report.checked >= 4500,
        "expected at least 4500 vectors, checked {}",
        report.checked
    );

    assert_eq!(
        TURN_ITEM_TAGS,
        fixture_tags(&golden, "OrchestrationV2TurnItem").as_slice()
    );
    assert_eq!(
        DOMAIN_EVENT_TAGS,
        fixture_tags(&golden, "OrchestrationV2DomainEvent").as_slice()
    );
    assert_eq!(
        COMMAND_TAGS,
        fixture_tags(&golden, "OrchestrationV2Command").as_slice()
    );
}

fn assert_samples_all_typed<T>(golden: &Value, name: &str)
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let mut checked = 0;
    for sample in golden["unions"][name]["samples"]
        .as_array()
        .expect("samples array")
    {
        if sample.get("ok").and_then(Value::as_bool) == Some(false)
            || sample.get("output").is_none()
        {
            continue;
        }
        let tag = sample["input"]
            .get("type")
            .and_then(Value::as_str)
            .expect("sample tag")
            .to_string();
        let decoded: T = serde_json::from_value(sample["input"].clone())
            .unwrap_or_else(|error| panic!("decode {name}/{tag}: {error}"));
        let encoded = serde_json::to_value(&decoded)
            .unwrap_or_else(|error| panic!("encode {name}/{tag}: {error}"));
        assert_eq!(
            encoded.get("type").and_then(Value::as_str),
            Some(tag.as_str()),
            "case {name}/{tag}"
        );
        assert_eq!(encoded, sample["output"], "case {name}/{tag}");
        checked += 1;
    }
    assert!(checked > 0, "no samples checked for {name}");
}

#[test]
fn turn_item_samples_all_typed() {
    let golden = golden();
    assert!(
        !golden["unions"]["OrchestrationV2TurnItem"]["samples"]
            .as_array()
            .expect("samples array")
            .is_empty()
    );
    assert_samples_all_typed::<OrchestrationV2TurnItem>(&golden, "OrchestrationV2TurnItem");
}

#[test]
fn domain_event_samples_all_typed() {
    let golden = golden();
    assert!(
        !golden["unions"]["OrchestrationV2DomainEvent"]["samples"]
            .as_array()
            .expect("samples array")
            .is_empty()
    );
    assert_samples_all_typed::<OrchestrationV2DomainEvent>(&golden, "OrchestrationV2DomainEvent");
}

#[test]
fn command_samples_all_typed() {
    let golden = golden();
    assert!(
        !golden["unions"]["OrchestrationV2Command"]["samples"]
            .as_array()
            .expect("samples array")
            .is_empty()
    );
    assert_samples_all_typed::<OrchestrationV2Command>(&golden, "OrchestrationV2Command");
}
