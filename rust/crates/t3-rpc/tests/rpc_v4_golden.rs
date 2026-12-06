//! Golden checks for the effect RPC v4.2 wire codec and the environment HTTP types.

use serde_json::Value;
use t3_parity_harness::vectors::{VectorReport, check_vectors};
use t3_rpc::codec::{
    Message, RequestId, decode_frame, decode_from_client, decode_from_server, encode_message,
};
use t3_rpc::http_types::{
    DESKTOP_READINESS_CHALLENGE_MAX_LENGTH, DESKTOP_READINESS_CHALLENGE_PARAM,
    DESKTOP_READINESS_PROOF_PATH, ROUTES, desktop_readiness_status,
};

const KNOWN_TAGS: [&str; 9] = [
    "Request",
    "Ack",
    "Interrupt",
    "Ping",
    "Eof",
    "Chunk",
    "Exit",
    "Defect",
    "Pong",
];

fn fixture() -> Value {
    t3_parity_harness::load_golden_json("wire/rpc_v4.json")
}

fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("expected a string, got {value}"))
}

fn parse_known(frame: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(frame) else {
        return false;
    };
    let items = match &value {
        Value::Array(items) => items.iter().collect::<Vec<_>>(),
        other => vec![other],
    };
    items.iter().all(|item| {
        item.as_object()
            .and_then(|object| object.get("_tag"))
            .and_then(Value::as_str)
            .is_some_and(|tag| KNOWN_TAGS.contains(&tag))
    })
}

fn envelopes(fixture: &Value) -> usize {
    let entries = fixture["envelopes"].as_array().expect("envelopes array");
    assert!(!entries.is_empty(), "empty envelopes fixture");
    let mut checks = 0;
    for entry in entries {
        let frame = text(&entry["frame"]);
        let messages = entry["messages"].as_array().expect("messages array");
        let reencoded = entry["reencoded"].as_array().expect("reencoded array");
        let unknown = messages.iter().any(|message| {
            !KNOWN_TAGS.contains(
                &message["_tag"]
                    .as_str()
                    .unwrap_or_else(|| panic!("message without _tag: {message}")),
            )
        });
        if unknown {
            assert!(
                decode_frame(frame).is_err(),
                "unknown-tag frame must fail to decode: {frame}"
            );
        } else {
            let decoded =
                decode_frame(frame).unwrap_or_else(|error| panic!("case {frame}: {error}"));
            assert_eq!(decoded.len(), messages.len(), "case {frame}: message count");
            for (index, message) in decoded.iter().enumerate() {
                assert_eq!(
                    encode_message(message).expect("encode"),
                    text(&reencoded[index]),
                    "case {frame}: reencoded[{index}]"
                );
            }
        }
        checks += 1;
    }
    checks
}

fn raw(fixture: &Value) -> usize {
    let raw = fixture["raw"].as_object().expect("raw object");
    assert!(!raw.is_empty(), "empty raw fixture");
    let mut checks = 0;
    for (name, script) in raw {
        for frame in script["sent"].as_array().expect("sent array") {
            let frame = text(frame);
            if parse_known(frame) {
                let decoded = decode_from_client(frame)
                    .unwrap_or_else(|error| panic!("raw.{name} sent {frame}: {error}"));
                assert!(!decoded.is_empty(), "raw.{name}: empty batch");
            }
            checks += 1;
        }
        for frame in script["received"].as_array().expect("received array") {
            let frame = text(frame);
            let decoded = decode_from_server(frame)
                .unwrap_or_else(|error| panic!("raw.{name} received {frame}: {error}"));
            assert_eq!(decoded.len(), 1, "raw.{name}: received frame is a batch");
            assert_eq!(
                encode_message(&decoded[0]).expect("encode"),
                frame,
                "raw.{name} received re-encode"
            );
            checks += 1;
        }
    }
    // The two scripted failures.
    assert!(
        decode_frame(text(&raw["malformed"]["sent"][0])).is_err(),
        "raw.malformed.sent[0] must fail"
    );
    assert!(
        decode_frame(text(&raw["unknownEnvelope"]["sent"][0])).is_err(),
        "raw.unknownEnvelope.sent[0] must fail"
    );
    checks + 2
}

fn constructors(fixture: &Value) -> usize {
    let raw = &fixture["raw"];
    let mut checks = 0;

    // raw.ping: the server answers Pong.
    let frame = text(&raw["ping"]["received"][0]);
    assert_eq!(
        encode_message(&Message::pong()).expect("encode"),
        frame,
        "case ping"
    );
    checks += 1;

    // raw.echo: Exit Success with the echoed value.
    let frame = text(&raw["echo"]["received"][0]);
    let value: Value = serde_json::from_str(frame).expect("echo frame");
    let id: RequestId = serde_json::from_value(value["requestId"].clone()).expect("requestId");
    assert_eq!(
        encode_message(&Message::exit_success(id, value["exit"]["value"].clone())).expect("encode"),
        frame,
        "case echo"
    );
    checks += 1;

    // raw.fail: Exit Failure with one Fail cause.
    let frame = text(&raw["fail"]["received"][0]);
    let value: Value = serde_json::from_str(frame).expect("fail frame");
    let id: RequestId = serde_json::from_value(value["requestId"].clone()).expect("requestId");
    assert_eq!(
        encode_message(&Message::exit_fail(
            id,
            value["exit"]["cause"][0]["error"].clone()
        ))
        .expect("encode"),
        frame,
        "case fail"
    );
    checks += 1;

    // raw.unknownTag: Exit Failure with one Die cause carrying the defect string.
    let frame = text(&raw["unknownTag"]["received"][0]);
    let value: Value = serde_json::from_str(frame).expect("unknownTag frame");
    let id: RequestId = serde_json::from_value(value["requestId"].clone()).expect("requestId");
    let defect = value["exit"]["cause"][0]["defect"].clone();
    assert_eq!(
        defect,
        Value::String("Unknown request tag: nope".to_string()),
        "case unknownTag"
    );
    assert_eq!(
        encode_message(&Message::exit_die(id, defect)).expect("encode"),
        frame,
        "case unknownTag"
    );
    checks += 1;

    // raw.stream: Chunk then Exit Success with null.
    let chunk_frame = text(&raw["stream"]["received"][0]);
    let exit_frame = text(&raw["stream"]["received"][1]);
    let chunk: Value = serde_json::from_str(chunk_frame).expect("chunk frame");
    let id: RequestId = serde_json::from_value(chunk["requestId"].clone()).expect("requestId");
    assert_eq!(
        encode_message(&Message::chunk(
            id.clone(),
            chunk["values"].as_array().expect("values").clone()
        ))
        .expect("encode"),
        chunk_frame,
        "case stream chunk"
    );
    assert_eq!(
        encode_message(&Message::exit_success(id, Value::Null)).expect("encode"),
        exit_frame,
        "case stream exit"
    );
    checks += 2;

    // raw.interrupt: Exit Failure with an Interrupt cause.
    let frame = text(&raw["interrupt"]["received"][0]);
    let value: Value = serde_json::from_str(frame).expect("interrupt frame");
    let id: RequestId = serde_json::from_value(value["requestId"].clone()).expect("requestId");
    let fiber_id = value["exit"]["cause"][0]["fiberId"]
        .as_i64()
        .expect("fiberId");
    assert_eq!(
        encode_message(&Message::exit_interrupt(id, Some(fiber_id))).expect("encode"),
        frame,
        "case interrupt"
    );
    checks += 1;

    // raw.dieString: a bare Defect message.
    let frame = text(&raw["dieString"]["received"][0]);
    let value: Value = serde_json::from_str(frame).expect("dieString frame");
    assert_eq!(
        value["defect"],
        Value::String("kaput".to_string()),
        "case dieString"
    );
    assert_eq!(
        encode_message(&Message::defect(value["defect"].clone())).expect("encode"),
        frame,
        "case dieString"
    );
    checks += 1;

    checks
}

fn client(fixture: &Value) -> usize {
    let mut checks = 0;
    for (section, from_client) in [("sent", true), ("received", false)] {
        for frame in fixture["client"][section].as_array().expect("frames array") {
            let frame = text(frame);
            let decoded = (if from_client {
                decode_from_client(frame)
            } else {
                decode_from_server(frame)
            })
            .unwrap_or_else(|error| panic!("client.{section} {frame}: {error}"));
            for message in &decoded {
                assert_eq!(
                    encode_message(message).expect("encode"),
                    frame,
                    "client.{section} re-encode"
                );
            }
            checks += 1;
        }
    }
    checks
}

fn http_vectors(fixture: &Value) -> VectorReport {
    let mut report = VectorReport::default();
    for (key, vectors) in fixture["http"]["errors"]
        .as_object()
        .expect("errors object")
    {
        let result = match key.as_str() {
            "EnvironmentRequestInvalidError" => {
                check_vectors::<t3_rpc::http_types::EnvironmentRequestInvalidError>(key, vectors)
            }
            "EnvironmentAuthInvalidError" => {
                check_vectors::<t3_rpc::http_types::EnvironmentAuthInvalidError>(key, vectors)
            }
            "EnvironmentScopeRequiredError" => {
                check_vectors::<t3_rpc::http_types::EnvironmentScopeRequiredError>(key, vectors)
            }
            "EnvironmentConnectApprovalPendingError" => check_vectors::<
                t3_rpc::http_types::EnvironmentConnectApprovalPendingError,
            >(key, vectors),
            "EnvironmentOperationForbiddenError" => check_vectors::<
                t3_rpc::http_types::EnvironmentOperationForbiddenError,
            >(key, vectors),
            "EnvironmentInternalError" => {
                check_vectors::<t3_rpc::http_types::EnvironmentInternalError>(key, vectors)
            }
            "EnvironmentResourceNotFoundError" => {
                check_vectors::<t3_rpc::http_types::EnvironmentResourceNotFoundError>(key, vectors)
            }
            other => panic!("unmapped error {other}"),
        };
        report.absorb(result);
    }
    for (key, vectors) in fixture["http"]["literals"]
        .as_object()
        .expect("literals object")
    {
        let result = match key.as_str() {
            "EnvironmentRequestInvalidReason" => {
                check_vectors::<t3_rpc::http_types::EnvironmentRequestInvalidReason>(key, vectors)
            }
            "EnvironmentAuthInvalidReason" => {
                check_vectors::<t3_rpc::http_types::EnvironmentAuthInvalidReason>(key, vectors)
            }
            "EnvironmentOperationForbiddenReason" => check_vectors::<
                t3_rpc::http_types::EnvironmentOperationForbiddenReason,
            >(key, vectors),
            "EnvironmentInternalErrorReason" => {
                check_vectors::<t3_rpc::http_types::EnvironmentInternalErrorReason>(key, vectors)
            }
            other => panic!("unmapped literal {other}"),
        };
        report.absorb(result);
    }
    for (key, vectors) in fixture["http"]["queries"]
        .as_object()
        .expect("queries object")
    {
        let result = match key.as_str() {
            "EnvironmentOrchestrationShellSnapshotQuery" => check_vectors::<
                t3_rpc::http_types::EnvironmentOrchestrationShellSnapshotQuery,
            >(key, vectors),
            "EnvironmentOrchestrationThreadBoundedSnapshotQuery" => check_vectors::<
                t3_rpc::http_types::EnvironmentOrchestrationThreadBoundedSnapshotQuery,
            >(key, vectors),
            "EnvironmentOrchestrationThreadHistoryQuery" => check_vectors::<
                t3_rpc::http_types::EnvironmentOrchestrationThreadHistoryQuery,
            >(key, vectors),
            other => panic!("unmapped query {other}"),
        };
        report.absorb(result);
    }
    report
}

fn routes_and_readiness(fixture: &Value) -> usize {
    let fixture_routes = fixture["http"]["routes"].as_array().expect("routes array");
    assert_eq!(
        ROUTES.len(),
        fixture_routes.len(),
        "ROUTES length must equal http.routes"
    );
    for (index, (route, expected)) in ROUTES.iter().zip(fixture_routes).enumerate() {
        let actual = serde_json::to_value(route).expect("route");
        assert_eq!(actual, *expected, "route[{index}] {:?}", route.name);
    }
    let constants = &fixture["constants"];
    assert_eq!(
        DESKTOP_READINESS_PROOF_PATH,
        text(&constants["DESKTOP_READINESS_PROOF_PATH"]),
        "DESKTOP_READINESS_PROOF_PATH"
    );
    assert_eq!(
        DESKTOP_READINESS_CHALLENGE_PARAM,
        text(&constants["DESKTOP_READINESS_CHALLENGE_PARAM"]),
        "DESKTOP_READINESS_CHALLENGE_PARAM"
    );
    assert_eq!(
        usize::try_from(
            constants["DESKTOP_READINESS_CHALLENGE_MAX_LENGTH"]
                .as_u64()
                .expect("max length")
        )
        .expect("max length fits usize"),
        DESKTOP_READINESS_CHALLENGE_MAX_LENGTH,
        "DESKTOP_READINESS_CHALLENGE_MAX_LENGTH"
    );
    let mut checks = ROUTES.len() + 3;
    for case in fixture["http"]["readiness"]
        .as_array()
        .expect("readiness array")
    {
        let expected =
            u16::try_from(case["status"].as_u64().expect("status")).expect("status fits u16");
        assert_eq!(
            desktop_readiness_status(
                case["secretPresent"].as_bool().expect("secretPresent"),
                case["challenge"].as_str(),
            ),
            expected,
            "readiness case {case}"
        );
        checks += 1;
    }
    checks
}

#[test]
fn rpc_v4_golden() {
    let fixture = fixture();
    let mut checks = 0;
    checks += envelopes(&fixture);
    checks += raw(&fixture);
    checks += constructors(&fixture);
    checks += client(&fixture);
    let report = http_vectors(&fixture);
    checks += report.checked;
    report.assert_clean();
    checks += routes_and_readiness(&fixture);
    assert!(checks >= 300, "only {checks} checks ran");
}
