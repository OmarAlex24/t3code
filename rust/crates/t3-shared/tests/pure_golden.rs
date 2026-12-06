//! Golden parity tests for `t3_shared::pure` against `golden/wire/shared_pure.json`.

use std::collections::HashMap;

use serde_json::{Map, Value};
use t3_parity_harness::load_golden_json;
use t3_shared::pure::advertised_endpoint::{
    create_advertised_endpoint, derive_ws_base_url, normalize_http_base_url,
};
use t3_shared::pure::changed_file_kind::{
    ChangedFile, classify_changed_file, is_test_changed_file, summarize_changed_files,
};
use t3_shared::pure::deduped_bodies::{
    DedupedBodySource, dedupe_snapshot_bodies, dedupe_subagent_bodies, dedupe_turn_item_bodies,
    restore_snapshot_bodies, restore_subagent_bodies, restore_turn_item_bodies,
};
use t3_shared::pure::id_table::{RecordContainer, decode_id_table, encode_id_table};
use t3_shared::pure::socket_frame_parts::{
    PART_PREFIX, PART_RECEIVED_FRAME, SOCKET_FRAME_PART_BYTES, SOCKET_FRAME_PARTS_QUERY_PARAM,
    SocketFrameJoiner, split_socket_frame,
};

fn wire(value: &Value) -> String {
    serde_json::to_string(value).expect("serialize golden value")
}

fn cases<'a>(section: &'a Value, name: &str) -> &'a [Value] {
    let cases = section[name]
        .as_array()
        .unwrap_or_else(|| panic!("missing section {name}"));
    assert!(!cases.is_empty(), "section {name} is empty");
    cases
}

struct FixtureSource {
    messages: HashMap<String, String>,
    checkpoints: HashMap<String, Vec<Value>>,
    subagents: HashMap<String, Map<String, Value>>,
}

impl FixtureSource {
    fn from_source(source: &Value) -> Self {
        let messages = source
            .get("messages")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let checkpoints = source
            .get("checkpoints")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_array()?.clone())))
                    .collect()
            })
            .unwrap_or_default();
        let subagents = source
            .get("subagents")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_object()?.clone())))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            messages,
            checkpoints,
            subagents,
        }
    }
}

impl DedupedBodySource for FixtureSource {
    fn message_text(&self, id: &str) -> Option<&str> {
        self.messages.get(id).map(String::as_str)
    }

    fn checkpoint_files(&self, id: &str) -> Option<&Vec<Value>> {
        self.checkpoints.get(id)
    }

    fn subagent(&self, id: &str) -> Option<&Map<String, Value>> {
        self.subagents.get(id)
    }
}

fn container_of(value: &Value) -> RecordContainer {
    match value.get("kind").and_then(Value::as_str) {
        Some("topLevel") => RecordContainer::TopLevel,
        Some("key") => RecordContainer::Key(
            value
                .get("key")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        _ => RecordContainer::None,
    }
}

fn utf16_len(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

#[test]
fn deduped_bodies_golden() {
    let fixture = load_golden_json("wire/shared_pure.json");
    let deduped = &fixture["dedupedBodies"];
    let source = FixtureSource::from_source(&deduped["source"]);

    for (index, case) in cases(deduped, "dedupeSubagentBodies").iter().enumerate() {
        let actual = dedupe_subagent_bodies(
            case["value"].as_object().expect("value object"),
            case["previous"].as_object(),
        );
        assert_eq!(
            wire(&Value::Object(actual)),
            wire(&case["output"]),
            "dedupeSubagentBodies case {index} input {}",
            case["value"]
        );
    }
    for (index, case) in cases(deduped, "restoreSubagentBodies").iter().enumerate() {
        let actual = restore_subagent_bodies(
            case["value"].as_object().expect("value object"),
            case["previous"].as_object(),
        );
        assert_eq!(
            wire(&Value::Object(actual)),
            wire(&case["output"]),
            "restoreSubagentBodies case {index} input {}",
            case["value"]
        );
    }
    for (index, case) in cases(deduped, "dedupeTurnItemBodies").iter().enumerate() {
        let actual =
            dedupe_turn_item_bodies(case["item"].as_object().expect("item object"), &source);
        assert_eq!(
            wire(&Value::Object(actual)),
            wire(&case["output"]),
            "dedupeTurnItemBodies case {index} input {}",
            case["item"]
        );
    }
    for (index, case) in cases(deduped, "restoreTurnItemBodies").iter().enumerate() {
        let actual =
            restore_turn_item_bodies(case["item"].as_object().expect("item object"), &source);
        assert_eq!(
            wire(&Value::Object(actual)),
            wire(&case["output"]),
            "restoreTurnItemBodies case {index} input {}",
            case["item"]
        );
    }
    for (index, case) in cases(deduped, "dedupeSnapshotBodies").iter().enumerate() {
        let actual = dedupe_snapshot_bodies(case["projection"].as_object().expect("projection"));
        assert_eq!(
            wire(&Value::Object(actual)),
            wire(&case["output"]),
            "dedupeSnapshotBodies case {index} input {}",
            case["projection"]
        );
    }
    for (index, case) in cases(deduped, "restoreSnapshotBodies").iter().enumerate() {
        let actual = restore_snapshot_bodies(case["projection"].as_object().expect("projection"));
        assert_eq!(
            wire(&Value::Object(actual)),
            wire(&case["output"]),
            "restoreSnapshotBodies case {index} input {}",
            case["projection"]
        );
    }
}

#[test]
fn id_table_golden() {
    let fixture = load_golden_json("wire/shared_pure.json");
    let id_table = &fixture["idTable"];

    for (index, case) in cases(id_table, "encode").iter().enumerate() {
        let name = case["name"].as_str().unwrap_or_default();
        let container = container_of(&case["container"]);
        let actual = encode_id_table(case["encoded"].clone(), &container);
        assert_eq!(
            wire(&actual),
            wire(&case["wire"]),
            "idTable.encode case {name} ({index})"
        );
    }
    for (index, case) in cases(id_table, "decode").iter().enumerate() {
        let name = case["name"].as_str().unwrap_or_default();
        let container = container_of(&case["container"]);
        let result = decode_id_table(case["raw"].clone(), &container);
        if case["ok"] == Value::Bool(false) {
            assert!(
                result.is_err(),
                "idTable.decode case {name} ({index}) should fail"
            );
        } else {
            let actual = result.unwrap_or_else(|error| panic!("decode case {name}: {error}"));
            assert_eq!(
                wire(&actual),
                wire(&case["decoded"]),
                "idTable.decode case {name} ({index})"
            );
        }
    }
}

#[test]
fn socket_frames_golden() {
    let fixture = load_golden_json("wire/shared_pure.json");
    let frames = &fixture["socketFrames"];

    assert_eq!(
        frames["queryParam"],
        Value::String(SOCKET_FRAME_PARTS_QUERY_PARAM.to_string())
    );
    assert_eq!(
        frames["defaultPartBytes"],
        Value::from(SOCKET_FRAME_PART_BYTES)
    );
    assert_eq!(frames["partPrefix"], Value::String(PART_PREFIX.to_string()));
    assert_eq!(
        frames["partReceivedFrame"],
        Value::String(PART_RECEIVED_FRAME.to_string())
    );

    for (index, case) in cases(frames, "splitSmall").iter().enumerate() {
        let frame = case["frame"].as_str().expect("frame string");
        let part_bytes =
            usize::try_from(case["partBytes"].as_u64().expect("partBytes")).expect("partBytes");
        let actual = split_socket_frame(frame, part_bytes);
        assert_eq!(
            wire(&Value::Array(
                actual.into_iter().map(Value::String).collect()
            )),
            wire(&case["parts"]),
            "socketFrames.splitSmall case {index} ({frame:?}, {part_bytes})"
        );
    }

    for (index, case) in cases(frames, "splitLarge").iter().enumerate() {
        let unit = case["unit"].as_str().expect("unit string");
        let count = usize::try_from(case["count"].as_u64().expect("count")).expect("count");
        let frame: String = unit.repeat(count);
        let actual = split_socket_frame(&frame, SOCKET_FRAME_PART_BYTES);
        let expected_parts = case["parts"].as_array().expect("parts array");
        assert_eq!(
            actual.len(),
            expected_parts.len(),
            "socketFrames.splitLarge case {index} ({unit} x{count}) part count"
        );
        for (part_index, (actual, expected)) in actual.iter().zip(expected_parts).enumerate() {
            assert_eq!(
                utf16_len(actual),
                usize::try_from(expected["utf16Length"].as_u64().expect("utf16Length"))
                    .expect("utf16Length"),
                "socketFrames.splitLarge case {index} part {part_index} utf16 length"
            );
            assert_eq!(
                actual.len(),
                usize::try_from(expected["utf8Bytes"].as_u64().expect("utf8Bytes"))
                    .expect("utf8Bytes"),
                "socketFrames.splitLarge case {index} part {part_index} utf8 bytes"
            );
        }
        let joined: String = actual
            .iter()
            .map(|part| part.strip_prefix(PART_PREFIX).unwrap_or(part).to_string())
            .collect();
        assert_eq!(
            joined, frame,
            "socketFrames.splitLarge case {index} reassembly"
        );
    }

    for (index, case) in cases(frames, "join").iter().enumerate() {
        let incoming = case["incoming"].as_array().expect("incoming array");
        let mut joiner = SocketFrameJoiner::default();
        let outgoing: Vec<Value> = incoming
            .iter()
            .map(|frame| Value::String(joiner.push(frame.as_str().expect("frame string"))))
            .collect();
        assert_eq!(
            wire(&Value::Array(outgoing)),
            wire(&case["outgoing"]),
            "socketFrames.join case {index} incoming {}",
            case["incoming"]
        );
    }
}

#[test]
fn changed_file_kind_golden() {
    let fixture = load_golden_json("wire/shared_pure.json");
    let changed = &fixture["changedFileKind"];

    for (index, case) in cases(changed, "classify").iter().enumerate() {
        let path = case["path"].as_str().expect("path string");
        let kind = classify_changed_file(path);
        assert_eq!(
            wire(&serde_json::to_value(kind).expect("serialize kind")),
            wire(&case["kind"]),
            "changedFileKind.classify case {index} ({path})"
        );
        assert_eq!(
            Value::Bool(is_test_changed_file(path)),
            case["isTest"],
            "changedFileKind.classify case {index} ({path}) isTest"
        );
    }

    let summarize = &changed["summarize"];
    let files: Vec<ChangedFile> =
        serde_json::from_value(summarize["files"].clone()).expect("deserialize summarize files");
    assert!(
        !files.is_empty(),
        "changedFileKind.summarize files is empty"
    );
    let actual =
        serde_json::to_value(summarize_changed_files(&files)).expect("serialize breakdown");
    assert_eq!(
        wire(&actual),
        wire(&summarize["output"]),
        "changedFileKind.summarize output"
    );
}

#[test]
fn advertised_endpoint_golden() {
    let fixture = load_golden_json("wire/shared_pure.json");
    let endpoints = &fixture["advertisedEndpoint"];

    for (index, case) in cases(endpoints, "normalizeHttpBaseUrl").iter().enumerate() {
        let input = case["input"].as_str().expect("input string");
        let result = normalize_http_base_url(input).map(Value::String);
        assert_endpoint_result(
            &result,
            case,
            &format!("normalizeHttpBaseUrl case {index} ({input})"),
        );
    }
    for (index, case) in cases(endpoints, "deriveWsBaseUrl").iter().enumerate() {
        let input = case["input"].as_str().expect("input string");
        let result = derive_ws_base_url(input).map(Value::String);
        assert_endpoint_result(
            &result,
            case,
            &format!("deriveWsBaseUrl case {index} ({input})"),
        );
    }
    for (index, case) in cases(endpoints, "createAdvertisedEndpoint")
        .iter()
        .enumerate()
    {
        let input = case["input"].as_object().expect("input object");
        let result = create_advertised_endpoint(input);
        let label = format!(
            "createAdvertisedEndpoint case {index} (id {})",
            input.get("id").and_then(Value::as_str).unwrap_or_default()
        );
        assert_endpoint_result(&result, case, &label);
    }
}

fn assert_endpoint_result(
    result: &Result<Value, t3_shared::pure::advertised_endpoint::EndpointError>,
    case: &Value,
    label: &str,
) {
    match (result, case.get("ok").and_then(Value::as_bool)) {
        (Ok(output), Some(true)) => {
            assert_eq!(
                wire(output),
                wire(case.get("output").expect("output")),
                "{label}"
            );
        }
        (Err(error), Some(false)) => {
            assert_eq!(
                error.to_string(),
                case["error"].as_str().expect("error string"),
                "{label}"
            );
        }
        _ => panic!("{label}: ok flag does not match the result"),
    }
}
