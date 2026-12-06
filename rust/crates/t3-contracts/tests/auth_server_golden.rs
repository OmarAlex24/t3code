//! Golden parity tests for `contracts/auth_server.json` (Wave 1B lane F1-05).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use t3_contracts::auth::*;
use t3_contracts::base::{PositiveInt, TrimmedNonEmptyString};
use t3_contracts::desktop_bootstrap::*;
use t3_contracts::environment::*;
use t3_contracts::forward_compat::TaggedUnion;
use t3_contracts::permissions::{CLIENT_GUARDED_RPC_SCOPES, client_rpc_required_scopes};
use t3_contracts::server::*;
use t3_parity_harness::vectors::{VectorReport, check_vectors};

fn golden() -> Value {
    t3_parity_harness::load_golden_json("contracts/auth_server.json")
}

fn schema<'a>(golden: &'a Value, name: &str) -> &'a Value {
    &golden["schemas"][name]
}

#[test]
fn auth_schemas_match_golden() {
    let golden = golden();
    let mut report = VectorReport::default();
    report.absorb(check_vectors::<ServerAuthPolicy>(
        "ServerAuthPolicy",
        schema(&golden, "ServerAuthPolicy"),
    ));
    report.absorb(check_vectors::<ServerAuthBootstrapMethod>(
        "ServerAuthBootstrapMethod",
        schema(&golden, "ServerAuthBootstrapMethod"),
    ));
    report.absorb(check_vectors::<ServerAuthSessionMethod>(
        "ServerAuthSessionMethod",
        schema(&golden, "ServerAuthSessionMethod"),
    ));
    report.absorb(check_vectors::<AuthEnvironmentScope>(
        "AuthEnvironmentScope",
        schema(&golden, "AuthEnvironmentScope"),
    ));
    report.absorb(check_vectors::<AuthGrantScope>(
        "AuthGrantScope",
        schema(&golden, "AuthGrantScope"),
    ));
    report.absorb(check_vectors::<AuthClientMetadataDeviceType>(
        "AuthClientMetadataDeviceType",
        schema(&golden, "AuthClientMetadataDeviceType"),
    ));
    report.absorb(check_vectors::<AuthWebSocketTicketUse>(
        "AuthWebSocketTicketUse",
        schema(&golden, "AuthWebSocketTicketUse"),
    ));
    report.absorb(check_vectors::<ServerAuthDescriptor>(
        "ServerAuthDescriptor",
        schema(&golden, "ServerAuthDescriptor"),
    ));
    report.absorb(check_vectors::<AuthBrowserSessionRequest>(
        "AuthBrowserSessionRequest",
        schema(&golden, "AuthBrowserSessionRequest"),
    ));
    report.absorb(check_vectors::<AuthBrowserSessionResult>(
        "AuthBrowserSessionResult",
        schema(&golden, "AuthBrowserSessionResult"),
    ));
    report.absorb(check_vectors::<AuthClientPresentationMetadata>(
        "AuthClientPresentationMetadata",
        schema(&golden, "AuthClientPresentationMetadata"),
    ));
    report.absorb(check_vectors::<AuthTokenExchangeRequest>(
        "AuthTokenExchangeRequest",
        schema(&golden, "AuthTokenExchangeRequest"),
    ));
    report.absorb(check_vectors::<AuthAccessTokenResult>(
        "AuthAccessTokenResult",
        schema(&golden, "AuthAccessTokenResult"),
    ));
    report.absorb(check_vectors::<AuthWebSocketTicketResult>(
        "AuthWebSocketTicketResult",
        schema(&golden, "AuthWebSocketTicketResult"),
    ));
    report.absorb(check_vectors::<AuthWebSocketTicketParams>(
        "AuthWebSocketTicketParams",
        schema(&golden, "AuthWebSocketTicketParams"),
    ));
    report.absorb(check_vectors::<AuthSessionState>(
        "AuthSessionState",
        schema(&golden, "AuthSessionState"),
    ));
    report.assert_clean();
    assert!(
        report.checked >= 373,
        "only {} auth cases checked",
        report.checked
    );
}

#[test]
fn desktop_bootstrap_schemas_match_golden() {
    let golden = golden();
    let mut report = VectorReport::default();
    report.absorb(check_vectors::<DesktopBackendBootstrapDelivery>(
        "DesktopBackendBootstrapDelivery",
        schema(&golden, "DesktopBackendBootstrapDelivery"),
    ));
    report.absorb(check_vectors::<DesktopBackendBootstrap>(
        "DesktopBackendBootstrap",
        schema(&golden, "DesktopBackendBootstrap"),
    ));
    report.assert_clean();
    assert!(
        report.checked >= 115,
        "only {} desktop cases checked",
        report.checked
    );
}

#[test]
fn environment_schemas_match_golden() {
    let golden = golden();
    let mut report = VectorReport::default();
    report.absorb(check_vectors::<ExecutionEnvironmentPlatformOs>(
        "ExecutionEnvironmentPlatformOs",
        schema(&golden, "ExecutionEnvironmentPlatformOs"),
    ));
    report.absorb(check_vectors::<ExecutionEnvironmentPlatformArch>(
        "ExecutionEnvironmentPlatformArch",
        schema(&golden, "ExecutionEnvironmentPlatformArch"),
    ));
    report.absorb(check_vectors::<EnvironmentMachineKind>(
        "EnvironmentMachineKind",
        schema(&golden, "EnvironmentMachineKind"),
    ));
    report.absorb(check_vectors::<ThreadEnvMode>(
        "ThreadEnvMode",
        schema(&golden, "ThreadEnvMode"),
    ));
    report.absorb(check_vectors::<WorktreeSubmodules>(
        "WorktreeSubmodules",
        schema(&golden, "WorktreeSubmodules"),
    ));
    report.absorb(check_vectors::<ServerSelfUpdateMethod>(
        "ServerSelfUpdateMethod",
        schema(&golden, "ServerSelfUpdateMethod"),
    ));
    report.absorb(check_vectors::<ServerSelfUpdateCapability>(
        "ServerSelfUpdateCapability",
        schema(&golden, "ServerSelfUpdateCapability"),
    ));
    report.absorb(check_vectors::<ExecutionEnvironmentPlatform>(
        "ExecutionEnvironmentPlatform",
        schema(&golden, "ExecutionEnvironmentPlatform"),
    ));
    report.absorb(check_vectors::<ServerInstallation>(
        "ServerInstallation",
        schema(&golden, "ServerInstallation"),
    ));
    report.absorb(check_vectors::<ExecutionEnvironmentCapabilities>(
        "ExecutionEnvironmentCapabilities",
        schema(&golden, "ExecutionEnvironmentCapabilities"),
    ));
    report.absorb(check_vectors::<ExecutionEnvironmentDescriptor>(
        "ExecutionEnvironmentDescriptor",
        schema(&golden, "ExecutionEnvironmentDescriptor"),
    ));
    report.absorb(check_vectors::<RepositoryIdentity>(
        "RepositoryIdentity",
        schema(&golden, "RepositoryIdentity"),
    ));
    report.absorb(check_vectors::<ScopedProjectRef>(
        "ScopedProjectRef",
        schema(&golden, "ScopedProjectRef"),
    ));
    report.absorb(check_vectors::<ScopedThreadRef>(
        "ScopedThreadRef",
        schema(&golden, "ScopedThreadRef"),
    ));
    report.assert_clean();
    assert!(
        report.checked >= 493,
        "only {} environment cases checked",
        report.checked
    );
}

#[test]
fn server_schemas_match_golden() {
    let golden = golden();
    let mut report = VectorReport::default();
    report.absorb(check_vectors::<ServerObservability>(
        "ServerObservability",
        schema(&golden, "ServerObservability"),
    ));
    report.absorb(check_vectors::<ServerConfig>(
        "ServerConfig",
        schema(&golden, "ServerConfig"),
    ));
    report.absorb(check_vectors::<EditorId>(
        "EditorId",
        schema(&golden, "EditorId"),
    ));
    report.assert_clean();
    assert!(
        report.checked >= 202,
        "only {} server cases checked",
        report.checked
    );
}

#[test]
fn auth_functions_match_golden() {
    let golden = golden();
    let mut checked = 0usize;
    for vector in golden["functions"]["authScopeResponse"]
        .as_array()
        .expect("authScopeResponse array")
    {
        let scopes: Vec<AuthEnvironmentScope> =
            serde_json::from_value(vector["args"].clone()).expect("scope array arg");
        assert_eq!(
            serde_json::to_value(auth_scope_response(&scopes)).expect("encode response"),
            vector["output"],
            "case authScopeResponse {input:?}",
            input = vector["args"]
        );
        checked += 1;
    }
    assert_eq!(checked, 8, "authScopeResponse vectors");
    for vector in golden["functions"]["authScopeRequiredResponse"]
        .as_array()
        .expect("authScopeRequiredResponse array")
    {
        let scope: AuthEnvironmentScope =
            serde_json::from_value(vector["args"].clone()).expect("scope arg");
        assert_eq!(
            serde_json::to_value(auth_scope_required_response(scope)).expect("encode response"),
            vector["output"],
            "case authScopeRequiredResponse {input:?}",
            input = vector["args"]
        );
        checked += 1;
    }
    assert_eq!(checked, 26, "authScopeRequiredResponse vectors");
    for vector in golden["functions"]["sessionGrantsScope"]
        .as_array()
        .expect("sessionGrantsScope array")
    {
        let session: SessionGrantInput =
            serde_json::from_value(vector["args"]["session"].clone()).expect("session arg");
        let scope: AuthEnvironmentScope =
            serde_json::from_value(vector["args"]["scope"].clone()).expect("scope arg");
        assert_eq!(
            serde_json::to_value(session_grants_scope(&session, scope)).expect("encode bool"),
            vector["output"],
            "case sessionGrantsScope {}",
            vector["name"]
        );
        checked += 1;
    }
    assert_eq!(checked, 224, "sessionGrantsScope vectors");
    for vector in golden["functions"]["sessionHasLegacyPermissions"]
        .as_array()
        .expect("sessionHasLegacyPermissions array")
    {
        let session: SessionGrantInput =
            serde_json::from_value(vector["args"].clone()).expect("session arg");
        assert_eq!(
            serde_json::to_value(session_has_legacy_permissions(&session)).expect("encode bool"),
            vector["output"],
            "case sessionHasLegacyPermissions {}",
            vector["name"]
        );
        checked += 1;
    }
    assert_eq!(checked, 235, "sessionHasLegacyPermissions vectors");
    assert_eq!(
        serde_json::to_value(AUTH_STANDARD_CLIENT_SCOPES).expect("encode scopes"),
        golden["functions"]["AuthStandardClientScopes"],
        "case AuthStandardClientScopes"
    );
    assert_eq!(
        serde_json::to_value(AUTH_ADMINISTRATIVE_CLIENT_SCOPES).expect("encode scopes"),
        golden["functions"]["AuthAdministrativeClientScopes"],
        "case AuthAdministrativeClientScopes"
    );
}

#[test]
fn client_rpc_permissions_match_golden() {
    let golden = golden();
    let table = golden["permissions"]["CLIENT_GUARDED_RPC_SCOPES"]
        .as_object()
        .expect("CLIENT_GUARDED_RPC_SCOPES object");
    assert_eq!(
        table.len(),
        CLIENT_GUARDED_RPC_SCOPES.len(),
        "CLIENT_GUARDED_RPC_SCOPES length"
    );
    let mut checked = 0usize;
    for ((method, scope), (expected_method, expected_scope)) in
        CLIENT_GUARDED_RPC_SCOPES.iter().zip(table.iter())
    {
        assert_eq!(expected_method, method, "table order at {checked}");
        assert_eq!(
            serde_json::to_value(scope).expect("encode scope"),
            *expected_scope,
            "scope for {method}"
        );
        checked += 1;
    }
    assert_eq!(checked, 77, "CLIENT_GUARDED_RPC_SCOPES entries");
    for vector in golden["permissions"]["clientRpcRequiredScopes"]
        .as_array()
        .expect("clientRpcRequiredScopes array")
    {
        let method = vector["args"].as_str().expect("method string");
        assert_eq!(
            serde_json::to_value(
                client_rpc_required_scopes(method, None).expect("required scopes")
            )
            .expect("encode scopes"),
            vector["output"],
            "case clientRpcRequiredScopes {method:?}"
        );
        checked += 1;
    }
    assert_eq!(checked, 157, "clientRpcRequiredScopes vectors");
}

#[test]
fn server_settings_defaults_match_golden() {
    let golden = golden();
    assert_eq!(
        serde_json::to_string(&default_server_settings().expect("defaults parse"))
            .expect("encode defaults"),
        serde_json::to_string(&golden["serverSettingsDefaults"]).expect("encode fixture"),
        "serverSettingsDefaults"
    );
}

/// The `x`/`y` literal the `OmittedWhenNull` and `ForwardCompatibleArray` probes use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum ProbeChoice {
    /// `x`
    #[serde(rename = "x")]
    X,
    /// `y`
    #[serde(rename = "y")]
    Y,
}

/// One member of the `ForwardCompatibleUnionArray` probe, discriminated by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum ProbeMember {
    /// The `a` member.
    A {
        /// A positive integer.
        n: PositiveInt,
    },
    /// The `b` member.
    B {
        /// A trimmed non-empty string.
        s: TrimmedNonEmptyString,
    },
}

impl TaggedUnion for ProbeMember {
    const TAG_KEY: &'static str = "kind";

    fn is_known_tag(tag: &str) -> bool {
        matches!(tag, "a" | "b")
    }
}

/// The `ForwardCompatibleOptional(PositiveInt)` probe struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ForwardCompatibleOptionalProbe {
    /// The always-required string.
    required: String,
    /// The forward-compatible optional value.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::forward_compatible_optional",
        skip_serializing_if = "Option::is_none"
    )]
    value: Option<PositiveInt>,
}

/// The `ForwardCompatibleNullable(TrimmedNonEmptyString)` probe struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ForwardCompatibleNullableProbe {
    /// The always-required string.
    required: String,
    /// The forward-compatible nullable value.
    #[serde(with = "t3_contracts::forward_compat::forward_compatible_nullable")]
    value: Option<TrimmedNonEmptyString>,
}

/// The `OmittedWhenNull(Choice)` probe struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct OmittedWhenNullProbe {
    /// The always-required string.
    required: String,
    /// The omitted-when-null value.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::omitted_when_null",
        skip_serializing_if = "Option::is_none"
    )]
    value: Option<ProbeChoice>,
}

/// The `ForwardCompatibleArray(Choice)` probe struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ForwardCompatibleArrayProbe {
    /// The always-required string.
    required: String,
    /// The forward-compatible array value.
    #[serde(with = "t3_contracts::forward_compat::forward_compatible_array")]
    value: Vec<ProbeChoice>,
}

/// The `ForwardCompatibleUnionArray` probe struct.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ForwardCompatibleUnionArrayProbe {
    /// The always-required string.
    required: String,
    /// The forward-compatible union array value.
    #[serde(with = "t3_contracts::forward_compat::forward_compatible_union_array")]
    value: Vec<ProbeMember>,
}

#[test]
fn forward_compat_probes_match_golden() {
    let golden = golden();
    let mut report = VectorReport::default();
    report.absorb(check_vectors::<ForwardCompatibleOptionalProbe>(
        "ForwardCompatibleOptional",
        &golden["forwardCompat"]["ForwardCompatibleOptional"],
    ));
    report.absorb(check_vectors::<ForwardCompatibleNullableProbe>(
        "ForwardCompatibleNullable",
        &golden["forwardCompat"]["ForwardCompatibleNullable"],
    ));
    report.absorb(check_vectors::<OmittedWhenNullProbe>(
        "OmittedWhenNull",
        &golden["forwardCompat"]["OmittedWhenNull"],
    ));
    report.absorb(check_vectors::<ForwardCompatibleArrayProbe>(
        "ForwardCompatibleArray",
        &golden["forwardCompat"]["ForwardCompatibleArray"],
    ));
    report.absorb(check_vectors::<ForwardCompatibleUnionArrayProbe>(
        "ForwardCompatibleUnionArray",
        &golden["forwardCompat"]["ForwardCompatibleUnionArray"],
    ));
    report.assert_clean();
    assert!(
        report.checked >= 145,
        "only {} forwardCompat cases checked",
        report.checked
    );
}

#[test]
fn fixture_carries_at_least_1300_cases() {
    // The vectors above exercise every case below; the golden file must stay large enough
    // for the port to be verified exhaustively.
    let golden = golden();
    let mut checked = 0usize;
    for group in [
        golden["schemas"].as_object().expect("schemas object"),
        golden["forwardCompat"]
            .as_object()
            .expect("forwardCompat object"),
    ] {
        for vectors in group.values() {
            checked += vectors["samples"].as_array().map_or(0, Vec::len);
            checked += vectors["mutations"].as_array().map_or(0, Vec::len);
        }
    }
    for name in [
        "authScopeResponse",
        "authScopeRequiredResponse",
        "sessionGrantsScope",
        "sessionHasLegacyPermissions",
    ] {
        checked += golden["functions"][name].as_array().map_or(0, Vec::len);
    }
    checked += golden["permissions"]["clientRpcRequiredScopes"]
        .as_array()
        .map_or(0, Vec::len);
    checked += golden["permissions"]["CLIENT_GUARDED_RPC_SCOPES"]
        .as_object()
        .map_or(0, serde_json::Map::len);
    checked += 1; // serverSettingsDefaults
    assert!(checked >= 1300, "only {checked} fixture cases");
}
