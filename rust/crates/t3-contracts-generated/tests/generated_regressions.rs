use serde::de::DeserializeOwned;
use serde_json::Value;
use t3_contracts_generated::generated::{
    agent_tools::{McpServerConfig, McpServerTransport},
    apps_server_src_preview_server_browser_page::ServerBrowserOperationError,
    device::{DeviceActionInput, EasDeviceHostConfig},
    git::GitPreparePullRequestThreadResult,
    model::ProviderOptionSelections,
    orchestration_v2::OrchestrationV2ProviderFailure,
    packages_source_control_gitlab_src_server_git_lab_cli::GitLabMergeRequestBodyReadError,
    preview::{BrowserRecordingFrameRate, HtmlPreviewColor, PreviewZoomFactor},
    provider_instance::ProviderInstanceEnvironmentVariable,
    provider_setup::{ProviderAuthResponse, SignInUrl},
    pull_request::PullRequestChangeBreakdown,
    relay_client::RelayClientInstallProgressEventSchema,
    resource_telemetry::{DesktopHostTelemetryMessage, DesktopHostTelemetrySnapshot},
    server::EnvironmentThemeColor,
    settings::{LoadBalancingWeights, StorageCleanupSettings},
    speech::SpeechAcceleration,
    terminal::{TerminalAttachInput, TerminalOpenInput},
    thread_tags::StoredThreadTags,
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

fn assert_roundtrip<T>(input: &str, expected: &str)
where
    T: DeserializeOwned + serde::Serialize,
{
    let decoded: T = serde_json::from_str(input).unwrap_or_else(|error| panic!("{input}: {error}"));
    assert_eq!(
        serde_json::to_string(&decoded).expect("value re-encodes"),
        expected
    );
}

#[test]
fn decoding_defaults_accept_explicit_null_when_undefined_is_on_the_wire() {
    let config: McpServerConfig = serde_json::from_str(
        r#"{"enabled":null,"transport":{"type":"http","url":"https://example.com","headers":[]}}"#,
    )
    .expect("withDecodingDefault accepts explicit null");
    assert!(config.enabled);

    let transport: McpServerTransport =
        serde_json::from_str(r#"{"type":"stdio","command":"node","args":null}"#)
            .expect("tagged union decoding defaults accept explicit null");
    let McpServerTransport::Stdio { args, env, .. } = transport else {
        panic!("expected stdio transport");
    };
    assert!(args.is_empty());
    assert!(env.is_empty());

    let cleanup: StorageCleanupSettings = serde_json::from_str(r#"{"worktreeKeepWhen":null}"#)
        .expect("literal decoding default accepts explicit null");
    assert_eq!(
        serde_json::to_string(&cleanup.worktree_keep_when).expect("literal re-encodes"),
        r#""uncommitted-changes""#
    );
}

#[test]
fn object_decoding_default_accepts_explicit_null() {
    let input = serde_json::json!({
        "code": {"additions": 1, "deletions": 2},
        "tests": {"additions": 0, "deletions": 0},
        "mocks": {"additions": 0, "deletions": 0},
        "generated": {"additions": 0, "deletions": 0},
        "docs": null,
    });
    let decoded: PullRequestChangeBreakdown =
        serde_json::from_value(input).expect("docs null decodes to its default");
    let docs = serde_json::to_value(&decoded.expect("breakdown is present").docs)
        .expect("docs re-encodes");
    assert_eq!(docs, serde_json::json!({"additions": 0, "deletions": 0}));
}

#[test]
fn decoding_default_key_rejects_explicit_null() {
    const KEY: &str = "packages/contracts/src/git.ts#GitPreparePullRequestThreadResult";
    let mut input: Value = serde_json::from_str(&fixture_input(KEY)).expect("fixture input parses");
    input
        .as_object_mut()
        .expect("fixture input is an object")
        .insert("isOnPullRequestHead".to_string(), Value::Null);
    assert!(serde_json::from_value::<GitPreparePullRequestThreadResult>(input).is_err());
}

#[test]
fn tagged_unions_decode_nested_untagged_union_leaves() {
    assert_roundtrip::<DeviceActionInput>(
        r#"{"type":"sendPush","deviceId":"dev-1","appId":"com.example.app","payload":{"aps":{"alert":"hi"}}}"#,
        r#"{"deviceId":"dev-1","type":"sendPush","appId":"com.example.app","payload":{"aps":{"alert":"hi"}}}"#,
    );
    assert_roundtrip::<DeviceActionInput>(
        r#"{"type":"sendPush","deviceId":"dev-1","appId":"com.example.app","payload":"{\"aps\":{\"alert\":\"hi\"}}"}"#,
        r#"{"deviceId":"dev-1","type":"sendPush","appId":"com.example.app","payload":"{\"aps\":{\"alert\":\"hi\"}}"}"#,
    );
    assert_roundtrip::<RelayClientInstallProgressEventSchema>(
        r#"{"type":"complete","status":{"status":"available","executablePath":"/usr/local/bin/relay","source":"managed","version":"1.2.3"}}"#,
        r#"{"type":"complete","status":{"status":"available","executablePath":"/usr/local/bin/relay","source":"managed","version":"1.2.3"}}"#,
    );
}

#[test]
fn regex_whitespace_rejects_javascript_bom_whitespace() {
    let input = |url: &str| {
        format!(
            r#"{{"class":"provider_error","message":"Sign in","code":null,"retryable":false,"verificationUrl":"{url}"}}"#
        )
    };
    assert!(
        serde_json::from_str::<OrchestrationV2ProviderFailure>(&input(
            "https://accounts.google.com/signin/continue?a\u{feff}b"
        ))
        .is_err()
    );
    assert!(
        serde_json::from_str::<OrchestrationV2ProviderFailure>(&input(
            "https://accounts.google.com/signin/continue?ab"
        ))
        .is_ok()
    );
}

#[test]
fn defect_json_numbers_serialize_like_json_stringify() {
    assert_roundtrip::<ServerBrowserOperationError>(
        r#"{"_tag":"ServerBrowserOperationError","tag":"x","message":"x","cause":1.0}"#,
        r#"{"_tag":"ServerBrowserOperationError","tag":"x","message":"x","cause":1}"#,
    );
    assert_roundtrip::<GitLabMergeRequestBodyReadError>(
        r#"{"_tag":"GitLabMergeRequestBodyReadError","operation":"createMergeRequest","command":"glab","cwd":"/repo","cause":-0}"#,
        r#"{"_tag":"GitLabMergeRequestBodyReadError","operation":"createMergeRequest","command":"glab","cwd":"/repo","cause":0}"#,
    );
}

#[test]
fn catch_decoding_falls_back_instead_of_rejecting() {
    for input in ["null", "123", "[123]", "{}", "\"x\""] {
        assert_roundtrip::<StoredThreadTags>(input, "[]");
    }
    assert_roundtrip::<StoredThreadTags>(r#"["a"," b "]"#, r#"["a"," b "]"#);
}

fn json_object(count: usize, key: impl Fn(usize) -> String) -> Value {
    Value::Object(
        (0..count)
            .map(|index| (key(index), Value::from("v")))
            .collect(),
    )
}

#[test]
fn record_max_properties_rejects_excess_entries() {
    let credentials = |count| serde_json::json!({ "type": "credentials", "values": json_object(count, |i| format!("k{i}")) });
    assert!(serde_json::from_value::<ProviderAuthResponse>(credentials(16)).is_ok());
    assert!(serde_json::from_value::<ProviderAuthResponse>(credentials(17)).is_err());

    let env = |count| json_object(count, |i| format!("K{i}"));
    let attach =
        |count| serde_json::json!({ "threadId": "t1", "terminalId": "term", "env": env(count) });
    assert!(serde_json::from_value::<TerminalAttachInput>(attach(128)).is_ok());
    assert!(serde_json::from_value::<TerminalAttachInput>(attach(129)).is_err());
    let open = |count| serde_json::json!({ "threadId": "t1", "terminalId": "term", "cwd": "/w", "env": env(count) });
    assert!(serde_json::from_value::<TerminalOpenInput>(open(128)).is_ok());
    assert!(serde_json::from_value::<TerminalOpenInput>(open(129)).is_err());
}

#[test]
fn struct_checks_run_after_decoding_defaults() {
    let eas = |extra: &str| format!(r#"{{"kind":"eas","id":"eas-1","label":"EAS"{extra}}}"#);
    assert!(
        serde_json::from_str::<EasDeviceHostConfig>(&eas(r#","maxSessionMinutes":5"#)).is_err()
    );
    assert!(serde_json::from_str::<EasDeviceHostConfig>(&eas(r#","idleMinutes":40"#)).is_err());
    assert_roundtrip::<EasDeviceHostConfig>(
        &eas(""),
        r#"{"kind":"eas","id":"eas-1","label":"EAS","accessToken":"","maxSessionMinutes":30,"idleMinutes":10,"maxConcurrentSessions":2}"#,
    );
    assert_roundtrip::<EasDeviceHostConfig>(
        &eas(r#","maxSessionMinutes":20,"idleMinutes":19"#),
        r#"{"kind":"eas","id":"eas-1","label":"EAS","accessToken":"","maxSessionMinutes":20,"idleMinutes":19,"maxConcurrentSessions":2}"#,
    );
}

#[test]
fn provider_environment_variable_decodes_the_stored_wire_form() {
    let secret = r#"{"provider":"onepassword","reference":"op://v/i/f"}"#;
    assert_roundtrip::<ProviderInstanceEnvironmentVariable>(
        r#"{"name":"API_KEY"}"#,
        r#"{"name":"API_KEY","value":"","sensitive":false}"#,
    );
    assert_roundtrip::<ProviderInstanceEnvironmentVariable>(
        r#"{"name":"API_KEY","value":null,"sensitive":null}"#,
        r#"{"name":"API_KEY","value":"","sensitive":false}"#,
    );
    assert_roundtrip::<ProviderInstanceEnvironmentVariable>(
        &format!(r#"{{"name":"API_KEY","value":"x","sensitive":false,"secret":{secret}}}"#),
        &format!(r#"{{"name":"API_KEY","value":"","sensitive":true,"secret":{secret}}}"#),
    );
    assert_roundtrip::<ProviderInstanceEnvironmentVariable>(
        r#"{"name":"API_KEY","value":"plain","sensitive":true,"valueRedacted":true}"#,
        r#"{"name":"API_KEY","value":"plain","sensitive":true,"valueRedacted":true}"#,
    );
    for input in [
        r#"{"name":"API_KEY","value":5}"#.to_string(),
        format!(r#"{{"name":"API_KEY","value":{secret}}}"#),
        r#"{"name":"API_KEY","sensitive":"yes"}"#.to_string(),
        r#"{"name":"API_KEY","value":"x","secret":"op://v/i/f"}"#.to_string(),
    ] {
        assert!(
            serde_json::from_str::<ProviderInstanceEnvironmentVariable>(&input).is_err(),
            "{input}"
        );
    }
}

#[test]
fn records_enumerate_array_index_keys_first() {
    assert_roundtrip::<ProviderOptionSelections>(
        r#"{"z":true,"0":"x"}"#,
        r#"[{"id":"0","value":"x"},{"id":"z","value":true}]"#,
    );
    assert_roundtrip::<ProviderOptionSelections>(
        r#"{"z":true," 1 ":false,"b":"","0":" x "}"#,
        r#"[{"id":"0","value":"x"},{"id":"z","value":true},{"id":"1","value":false}]"#,
    );
    assert_roundtrip::<LoadBalancingWeights>(r#"{"z":1,"0":2}"#, r#"{"0":2,"z":1}"#);
    assert_roundtrip::<LoadBalancingWeights>(
        r#"{" z":1,"1 ":2,"a":3,"0 ":4}"#,
        r#"{"0":4,"1":2,"z":1,"a":3}"#,
    );
}
