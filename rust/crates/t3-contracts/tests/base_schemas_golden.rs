//! Golden parity tests for `contracts/base_schemas.json`.

use serde_json::Value;
use t3_contracts::{
    CliArgsString, ClientConnectionMethod, ClientDeviceType, ClientOs, ClientSurface,
    ClientWebDeployment, DateTimeUtc, DpopFailureReason, GitRefName, IsoDateTime, NonBlankString,
    NonNegativeInt, Port, PositiveInt, RpcClientId, TrimmedNonEmptyString, TrimmedString,
};

fn golden() -> Value {
    t3_parity_harness::load_golden_json("contracts/base_schemas.json")
}

fn schema<'a>(golden: &'a Value, name: &str) -> &'a Value {
    &golden["schemas"][name]
}

fn check_string_decode<T>(vectors: &Value, label: &str)
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let mut checked = 0;
    for vector in vectors.as_array().expect("decode vectors array") {
        let input = &vector["input"];
        let ok = vector["ok"].as_bool().expect("ok flag");
        let actual = serde_json::from_value::<T>(input.clone());
        if ok {
            let decoded: T = actual.unwrap_or_else(|e| panic!("case {label} {input:?}: {e}"));
            assert_eq!(
                serde_json::to_value(&decoded).expect("serialize"),
                vector["output"],
                "case {label} {input:?}"
            );
        } else {
            assert!(actual.is_err(), "case {label} {input:?} should fail");
        }
        checked += 1;
    }
    assert!(checked > 0, "no cases checked for {label}");
}

fn check_string_encode<T>(vectors: &Value, label: &str)
where
    T: t3_contracts::WireString,
{
    let mut checked = 0;
    for vector in vectors.as_array().expect("encode vectors array") {
        let input = &vector["input"];
        let ok = vector["ok"].as_bool().expect("ok flag");
        let input_str = input.as_str().expect("encode inputs are strings");
        let encoded = T::encode_raw(input_str);
        if ok {
            assert_eq!(
                Value::String(
                    encoded.unwrap_or_else(|e| panic!("case {label} {input_str:?}: {e}"))
                ),
                vector["output"],
                "case {label} {input_str:?}"
            );
        } else {
            assert!(encoded.is_err(), "case {label} {input_str:?} should fail");
        }
        checked += 1;
    }
    assert!(checked > 0, "no cases checked for {label}");
}

macro_rules! check_entity_id_vectors {
    ($vectors:expr, $kind:literal) => {{
        macro_rules! run {
            ($t:ty) => {{
                let label = concat!($kind, " ", stringify!($t));
                if $kind == "decode" {
                    check_string_decode::<$t>($vectors, &label);
                } else {
                    check_string_encode::<$t>($vectors, &label);
                }
            }};
        }
        run!(t3_contracts::ThreadId);
        run!(t3_contracts::ProjectId);
        run!(t3_contracts::EnvironmentId);
        run!(t3_contracts::CommandId);
        run!(t3_contracts::EventId);
        run!(t3_contracts::MessageId);
        run!(t3_contracts::TurnId);
        run!(t3_contracts::RunId);
        run!(t3_contracts::RunAttemptId);
        run!(t3_contracts::NodeId);
        run!(t3_contracts::GuestShareId);
        run!(t3_contracts::GuestMessageId);
        run!(t3_contracts::AuthSessionId);
        run!(t3_contracts::ProviderItemId);
        run!(t3_contracts::ProviderSessionId);
        run!(t3_contracts::ProviderThreadId);
        run!(t3_contracts::ProviderTurnId);
        run!(t3_contracts::TurnItemId);
        run!(t3_contracts::RuntimeRequestId);
        run!(t3_contracts::ScheduledTaskId);
        run!(t3_contracts::SecretRef);
        run!(t3_contracts::ApprovalRequestId);
        run!(t3_contracts::CheckpointRef);
        run!(t3_contracts::CheckpointId);
        run!(t3_contracts::CheckpointScopeId);
        run!(t3_contracts::ContextHandoffId);
        run!(t3_contracts::ContextTransferId);
        run!(t3_contracts::RawEventId);
        run!(t3_contracts::PlanId);
    }};
}

#[test]
fn string_schemas_match_golden() {
    let golden = golden();
    for (name, check) in [
        ("TrimmedString", 0u8),
        ("TrimmedNonEmptyString", 1),
        ("NonBlankString", 2),
        ("CliArgsString", 3),
        ("GitRefName", 4),
    ] {
        let section = schema(&golden, name);
        match check {
            0 => {
                check_string_decode::<TrimmedString>(&section["decode"], "TrimmedString.decode");
                check_string_encode::<TrimmedString>(&section["encode"], "TrimmedString.encode");
            }
            1 => {
                check_string_decode::<TrimmedNonEmptyString>(
                    &section["decode"],
                    "TrimmedNonEmptyString.decode",
                );
                check_string_encode::<TrimmedNonEmptyString>(
                    &section["encode"],
                    "TrimmedNonEmptyString.encode",
                );
            }
            2 => {
                check_string_decode::<NonBlankString>(&section["decode"], "NonBlankString.decode");
                check_string_encode::<NonBlankString>(&section["encode"], "NonBlankString.encode");
            }
            3 => {
                check_string_decode::<CliArgsString>(&section["decode"], "CliArgsString.decode");
                check_string_encode::<CliArgsString>(&section["encode"], "CliArgsString.encode");
            }
            _ => {
                check_string_decode::<GitRefName>(&section["decode"], "GitRefName.decode");
                check_string_encode::<GitRefName>(&section["encode"], "GitRefName.encode");
            }
        }
    }
}

#[test]
fn iso_date_time_schema_is_plain_string() {
    let golden = golden();
    let vectors = schema(&golden, "IsoDateTime");
    let mut decoded = 0;
    for vector in vectors["decode"].as_array().expect("decode array") {
        let input = &vector["input"];
        let ok = vector["ok"].as_bool().expect("ok flag");
        if let Some(raw) = input.as_str() {
            assert!(ok, "case IsoDateTime.decode {raw:?} must succeed");
            let value: IsoDateTime = serde_json::from_value(input.clone()).expect("decode string");
            assert_eq!(value, raw, "case IsoDateTime.decode {raw:?}");
        } else {
            assert!(!ok, "case IsoDateTime.decode {input:?} must fail");
        }
        decoded += 1;
    }
    assert!(decoded > 0, "no decode cases checked");
    let mut encoded = 0;
    for vector in vectors["encode"].as_array().expect("encode array") {
        let raw = vector["input"].as_str().expect("encode inputs are strings");
        let value: IsoDateTime = serde_json::from_value(vector["input"].clone()).expect("decode");
        assert_eq!(value, raw, "case IsoDateTime.encode {raw:?}");
        encoded += 1;
    }
    assert!(encoded > 0, "no encode cases checked");
}

#[test]
fn entity_id_schemas_match_golden() {
    let golden = golden();
    let entity = &golden["schemas"]["EntityId"];
    check_entity_id_vectors!(&entity["decode"], "decode");
    check_entity_id_vectors!(&entity["encode"], "encode");
}

fn check_int<T>(vectors: &Value, label: &str)
where
    T: t3_contracts::WireInt + serde::Serialize,
{
    let mut checked = 0;
    for vector in vectors.as_array().expect("vectors array") {
        let input = &vector["input"];
        let ok = vector["ok"].as_bool().expect("ok flag");
        let decoded = T::decode_json(input);
        if ok {
            let value = decoded.unwrap_or_else(|e| panic!("case {label} {input:?}: {e}"));
            assert_eq!(
                serde_json::to_value(&value).expect("serialize"),
                vector["output"],
                "case {label} {input:?}"
            );
        } else {
            assert!(decoded.is_err(), "case {label} {input:?} should fail");
        }
        checked += 1;
    }
    assert!(checked > 0, "no cases checked for {label}");
}

#[test]
fn int_schemas_match_golden() {
    let golden = golden();
    check_int::<NonNegativeInt>(
        &schema(&golden, "NonNegativeInt")["decode"],
        "NonNegativeInt.decode",
    );
    check_int::<NonNegativeInt>(
        &schema(&golden, "NonNegativeInt")["encode"],
        "NonNegativeInt.encode",
    );
    check_int::<PositiveInt>(
        &schema(&golden, "PositiveInt")["decode"],
        "PositiveInt.decode",
    );
    check_int::<PositiveInt>(
        &schema(&golden, "PositiveInt")["encode"],
        "PositiveInt.encode",
    );
    check_int::<Port>(&schema(&golden, "PortSchema")["decode"], "Port.decode");
    check_int::<Port>(&schema(&golden, "PortSchema")["encode"], "Port.encode");
    check_int::<RpcClientId>(
        &schema(&golden, "RpcClientId")["decode"],
        "RpcClientId.decode",
    );
    check_int::<RpcClientId>(
        &schema(&golden, "RpcClientId")["encode"],
        "RpcClientId.encode",
    );
}

fn check_literal_decode<T>(
    input: &Value,
    ok: bool,
    output: &Value,
    label: &str,
    as_str: fn(T) -> &'static str,
) where
    T: Copy + serde::de::DeserializeOwned,
{
    let decoded = serde_json::from_value::<T>(input.clone());
    if ok {
        let value = decoded.unwrap_or_else(|e| panic!("case {label} {input:?}: {e}"));
        assert_eq!(
            Value::String(as_str(value).to_string()),
            *output,
            "case {label} {input:?}"
        );
    } else {
        assert!(decoded.is_err(), "case {label} {input:?} should fail");
    }
}

#[test]
fn literals_match_golden() {
    let golden = golden();
    let literals = golden["literals"].as_object().expect("literals object");
    let mut checked = 0;
    for (name, section) in literals {
        let expected: Vec<Value> = section["literals"]
            .as_array()
            .expect("literals array")
            .clone();
        let all: Vec<Value> = match name.as_str() {
            "DpopFailureReason" => DpopFailureReason::ALL
                .iter()
                .map(|v| Value::String(v.as_str().to_string()))
                .collect(),
            "ClientSurface" => ClientSurface::ALL
                .iter()
                .map(|v| Value::String(v.as_str().to_string()))
                .collect(),
            "ClientOs" => ClientOs::ALL
                .iter()
                .map(|v| Value::String(v.as_str().to_string()))
                .collect(),
            "ClientDeviceType" => ClientDeviceType::ALL
                .iter()
                .map(|v| Value::String(v.as_str().to_string()))
                .collect(),
            "ClientWebDeployment" => ClientWebDeployment::ALL
                .iter()
                .map(|v| Value::String(v.as_str().to_string()))
                .collect(),
            "ClientConnectionMethod" => ClientConnectionMethod::ALL
                .iter()
                .map(|v| Value::String(v.as_str().to_string()))
                .collect(),
            other => panic!("unknown literal {other}"),
        };
        assert_eq!(all, expected, "case literals.{name}");
        let vectors = section["decode"].as_array().expect("decode array");
        assert!(!vectors.is_empty(), "no decode cases for literals.{name}");
        let label = format!("literals.{name}");
        for vector in vectors {
            let input = &vector["input"];
            let ok = vector["ok"].as_bool().expect("ok flag");
            let output = &vector["output"];
            match name.as_str() {
                "DpopFailureReason" => {
                    check_literal_decode(input, ok, output, &label, DpopFailureReason::as_str);
                }
                "ClientSurface" => {
                    check_literal_decode(input, ok, output, &label, ClientSurface::as_str);
                }
                "ClientOs" => check_literal_decode(input, ok, output, &label, ClientOs::as_str),
                "ClientDeviceType" => {
                    check_literal_decode(input, ok, output, &label, ClientDeviceType::as_str);
                }
                "ClientWebDeployment" => {
                    check_literal_decode(input, ok, output, &label, ClientWebDeployment::as_str);
                }
                _ => {
                    check_literal_decode(input, ok, output, &label, ClientConnectionMethod::as_str);
                }
            }
            checked += 1;
        }
    }
    assert!(checked > 0, "no literal cases checked");
}

#[test]
fn functions_match_golden() {
    let golden = golden();
    let mut checked = 0;
    for vector in golden["functions"]["trimUnescapedCliArgEdges"]
        .as_array()
        .expect("trimUnescapedCliArgEdges array")
    {
        let input = vector["input"].as_str().expect("string input");
        assert_eq!(
            t3_contracts::trim_unescaped_cli_arg_edges(input),
            vector["output"].as_str().expect("string output"),
            "case trimUnescapedCliArgEdges {input:?}"
        );
        checked += 1;
    }
    for vector in golden["functions"]["trimAsciiWhitespace"]
        .as_array()
        .expect("trimAsciiWhitespace array")
    {
        let input = vector["input"].as_str().expect("string input");
        assert_eq!(
            t3_contracts::trim_ascii_whitespace(input),
            vector["output"].as_str().expect("string output"),
            "case trimAsciiWhitespace {input:?}"
        );
        checked += 1;
    }
    assert!(checked > 0, "no function cases checked");
}

#[test]
fn date_time_utc_matches_golden() {
    let golden = golden();
    let mut checked = 0;
    for vector in golden["dateTimeUtc"].as_array().expect("dateTimeUtc array") {
        let input = &vector["input"];
        let ok = vector["ok"].as_bool().expect("ok flag");
        let decoded = serde_json::from_value::<DateTimeUtc>(input.clone());
        if ok {
            let value = decoded.unwrap_or_else(|e| panic!("case dateTimeUtc {input:?}: {e}"));
            assert_eq!(
                value.epoch_millis(),
                vector["epochMillis"].as_i64().expect("epochMillis"),
                "case dateTimeUtc {input:?}"
            );
            assert_eq!(
                Value::String(value.to_iso_string()),
                vector["encoded"],
                "case dateTimeUtc {input:?}"
            );
        } else {
            assert!(decoded.is_err(), "case dateTimeUtc {input:?} should fail");
        }
        checked += 1;
    }
    assert!(checked > 0, "no dateTimeUtc cases checked");
}

#[test]
fn entity_id_names_match_golden() {
    let golden = golden();
    let expected: Vec<String> = golden["entityIds"]
        .as_array()
        .expect("entityIds array")
        .iter()
        .map(|v| v.as_str().expect("string name").to_string())
        .collect();
    assert_eq!(expected.len(), t3_contracts::ENTITY_ID_NAMES.len());
    for (name, expected_name) in expected.iter().zip(t3_contracts::ENTITY_ID_NAMES) {
        assert_eq!(name, expected_name);
    }
}
