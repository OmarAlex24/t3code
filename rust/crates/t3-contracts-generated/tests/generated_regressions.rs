use serde::de::DeserializeOwned;
use serde_json::Value;
use t3_contracts_generated::generated::{
    preview::{BrowserRecordingFrameRate, HtmlPreviewColor, PreviewZoomFactor},
    provider_setup::SignInUrl,
    resource_telemetry::{DesktopHostTelemetryMessage, DesktopHostTelemetrySnapshot},
    server::EnvironmentThemeColor,
    speech::SpeechAcceleration,
    usage::UsageDay,
};

fn fixture_input(key: &str) -> String {
    let fixture = t3_parity_harness::load_golden_json("contracts/generated_schemas.json");
    fixture
        .get("schemas")
        .and_then(|schemas| schemas.get(key))
        .and_then(|schema| schema.get("valid"))
        .and_then(Value::as_array)
        .and_then(|valid| valid.first())
        .and_then(|vector| vector.get("in"))
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing valid input for {key}"))
        .to_string()
}

fn without_key(input: &str, key: &str) -> Value {
    let mut input: Value = serde_json::from_str(input).expect("fixture input parses");
    input
        .as_object_mut()
        .unwrap_or_else(|| panic!("fixture input is not an object"))
        .remove(key);
    input
}

fn assert_numeric_literal<T>(input: &str, expected: &str)
where
    T: DeserializeOwned + serde::Serialize,
{
    let decoded: T = serde_json::from_str(input).unwrap_or_else(|error| panic!("{input}: {error}"));
    assert_eq!(
        serde_json::to_string(&decoded).expect("literal re-encodes"),
        expected
    );
}

#[test]
fn numeric_literals_decode_canonical_js_numbers() {
    assert_numeric_literal::<PreviewZoomFactor>("1.0", "1");
    assert_numeric_literal::<PreviewZoomFactor>("1e0", "1");
    assert_numeric_literal::<PreviewZoomFactor>("0.50", "0.5");
    assert_numeric_literal::<BrowserRecordingFrameRate>("3e1", "30");
}

#[test]
fn required_option_from_null_or_rejects_missing_speed_limit() {
    const SNAPSHOT: &str =
        "packages/contracts/src/resourceTelemetry.ts#DesktopHostTelemetrySnapshot";
    const MESSAGE: &str = "packages/contracts/src/resourceTelemetry.ts#DesktopHostTelemetryMessage";

    let snapshot = without_key(&fixture_input(SNAPSHOT), "speedLimitPercent");
    assert!(serde_json::from_value::<DesktopHostTelemetrySnapshot>(snapshot).is_err());

    let message = without_key(&fixture_input(MESSAGE), "speedLimitPercent");
    assert!(serde_json::from_value::<DesktopHostTelemetryMessage>(message).is_err());
}

#[test]
fn regexes_keep_javascript_ascii_digit_semantics() {
    assert!(serde_json::from_str::<EnvironmentThemeColor>("\"#٠٠٠\"").is_err());
    assert!(serde_json::from_str::<UsageDay>("\"٢٠٢٦-٠١-٠٢\"").is_err());
    assert!(serde_json::from_str::<UsageDay>("\"2026-01-02\"").is_ok());
}

#[test]
fn regexes_keep_javascript_ascii_case_insensitive_semantics() {
    assert!(serde_json::from_str::<HtmlPreviewColor>("\"blac\u{212a}\"").is_err());
    assert!(serde_json::from_str::<HtmlPreviewColor>("\"black\"").is_ok());
    assert!(serde_json::from_str::<SignInUrl>("\"http\u{17f}://example.com\"").is_err());
    assert!(serde_json::from_str::<SignInUrl>("\"https://example.com\"").is_ok());
}

#[test]
fn regex_dot_rejects_javascript_line_terminators() {
    assert!(serde_json::from_str::<SpeechAcceleration>("\"gpu:\r\"").is_err());
    assert!(serde_json::from_str::<SpeechAcceleration>("\"gpu:\u{2028}\"").is_err());
    assert!(serde_json::from_str::<SpeechAcceleration>("\"gpu:\u{2029}\"").is_err());
    assert!(serde_json::from_str::<SpeechAcceleration>("\"gpu:0\"").is_ok());
}
