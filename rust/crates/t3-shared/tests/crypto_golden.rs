//! Golden parity tests for `crypto` against `golden/wire/crypto.json`.

use serde_json::{Value, json};
use t3_parity_harness::load_golden_json;
use t3_shared::crypto::{
    desktop_bootstrap_token::{
        DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS, DesktopTokenError, current_desktop_bootstrap_token,
        is_valid_desktop_bootstrap_token,
    },
    desktop_readiness_proof::{
        DESKTOP_READINESS_CHALLENGE_MAX_LENGTH, DESKTOP_READINESS_CHALLENGE_PARAM,
        DESKTOP_READINESS_PROOF_PATH, desktop_readiness_proof, is_valid_desktop_readiness_proof,
    },
    dpop::{
        DPOP_MAX_CLOCK_SKEW_SECONDS, DpopPublicJwk, DpopVerificationResult, DpopVerifyInput,
        compute_dpop_access_token_hash, compute_dpop_jwk_thumbprint, normalize_dpop_htu,
        verify_dpop_proof,
    },
    relay_jwt::{
        Claims, RELAY_ACTIVITY_PUBLISH_TYP, RELAY_HEALTH_REQUEST_TYP, RELAY_HEALTH_RESPONSE_TYP,
        RELAY_HOOK_DELIVERY_HEADER, RELAY_HOOK_DELIVERY_TYP, RELAY_LINK_PROOF_TYP,
        RELAY_MANAGED_TUNNEL_RECOVERY_TYP, RELAY_MINT_REQUEST_TYP, RELAY_MINT_RESPONSE_TYP,
        VerifyRelayJwtInput, decode_relay_jwt, import_relay_private_key, import_relay_public_key,
        normalize_relay_issuer, sign_relay_jwt, verify_relay_jwt,
    },
};

fn get_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing string key {key}"))
}

fn get_bool(value: &Value, key: &str) -> bool {
    value
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or_else(|| panic!("missing bool key {key}"))
}

fn get_i64(value: &Value, key: &str) -> i64 {
    value
        .get(key)
        .and_then(Value::as_i64)
        .unwrap_or_else(|| panic!("missing integer key {key}"))
}

fn optional_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    match value.get(key) {
        None | Some(Value::Null) => None,
        Some(other) => Some(
            other
                .as_str()
                .unwrap_or_else(|| panic!("{key} is not a string")),
        ),
    }
}

fn optional_f64(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn optional_i64(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

fn claims_of(value: &Value) -> Claims {
    value
        .as_object()
        .cloned()
        .unwrap_or_else(|| panic!("expected a JSON object"))
}

#[test]
fn relay_jwt_constants_match_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let constants = fixture["relayJwt"]["constants"]
        .as_object()
        .unwrap_or_else(|| panic!("relayJwt.constants missing"));
    assert!(!constants.is_empty(), "relayJwt.constants is empty");
    let expected = json!({
        "RELAY_LINK_PROOF_TYP": RELAY_LINK_PROOF_TYP,
        "RELAY_MINT_REQUEST_TYP": RELAY_MINT_REQUEST_TYP,
        "RELAY_HEALTH_REQUEST_TYP": RELAY_HEALTH_REQUEST_TYP,
        "RELAY_MINT_RESPONSE_TYP": RELAY_MINT_RESPONSE_TYP,
        "RELAY_HEALTH_RESPONSE_TYP": RELAY_HEALTH_RESPONSE_TYP,
        "RELAY_ACTIVITY_PUBLISH_TYP": RELAY_ACTIVITY_PUBLISH_TYP,
        "RELAY_MANAGED_TUNNEL_RECOVERY_TYP": RELAY_MANAGED_TUNNEL_RECOVERY_TYP,
        "RELAY_HOOK_DELIVERY_TYP": RELAY_HOOK_DELIVERY_TYP,
        "RELAY_HOOK_DELIVERY_HEADER": RELAY_HOOK_DELIVERY_HEADER,
    });
    let expected = expected.as_object().unwrap();
    assert_eq!(constants.len(), expected.len(), "constants key count");
    for (name, value) in constants {
        assert_eq!(
            value,
            expected
                .get(name)
                .unwrap_or_else(|| panic!("unknown constant {name}")),
            "constant {name}"
        );
    }
}

#[test]
fn relay_jwt_normalize_issuer_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let cases = fixture["relayJwt"]["normalizeRelayIssuer"]
        .as_array()
        .unwrap_or_else(|| panic!("relayJwt.normalizeRelayIssuer missing"));
    assert!(!cases.is_empty(), "normalizeRelayIssuer is empty");
    for case in cases {
        let input = get_str(case, "input");
        assert_eq!(
            normalize_relay_issuer(input),
            get_str(case, "output"),
            "normalizeRelayIssuer case {input:?}"
        );
    }
}

#[test]
fn relay_jwt_sign_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let keys = &fixture["relayJwt"]["keys"];
    let private_pem = get_str(keys, "privatePem");
    let escaped_pem = get_str(keys, "privatePemEscaped");
    let cases = fixture["relayJwt"]["sign"]
        .as_array()
        .unwrap_or_else(|| panic!("relayJwt.sign missing"));
    assert!(!cases.is_empty(), "relayJwt.sign is empty");
    let key = import_relay_private_key(private_pem).unwrap();
    let escaped_key = import_relay_private_key(escaped_pem).unwrap();
    for case in cases {
        let name = get_str(case, "typ");
        let payload = claims_of(&case["payload"]);
        let token = sign_relay_jwt(&key, name, &payload);
        assert_eq!(token, get_str(case, "token"), "sign case {name}");
        let escaped_token = sign_relay_jwt(&escaped_key, name, &payload);
        assert_eq!(escaped_token, token, "sign escaped PEM case {name}");
        let decoded = decode_relay_jwt(&token)
            .unwrap_or_else(|error| panic!("sign case {name}: decode failed: {error}"));
        assert_eq!(decoded, payload, "sign case {name} decodes back");
    }
}

#[test]
fn relay_jwt_verify_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let cases = fixture["relayJwt"]["verify"]
        .as_array()
        .unwrap_or_else(|| panic!("relayJwt.verify missing"));
    assert!(!cases.is_empty(), "relayJwt.verify is empty");
    for case in cases {
        let name = get_str(case, "name");
        let input = &case["input"];
        let public_key = import_relay_public_key(get_str(input, "publicKeyPem"))
            .unwrap_or_else(|error| panic!("verify case {name}: {error}"));
        let verify_input = VerifyRelayJwtInput {
            public_key: &public_key,
            token: get_str(input, "token"),
            typ: get_str(input, "typ"),
            issuer: get_str(input, "issuer"),
            audience: get_str(input, "audience"),
            max_token_age_seconds: optional_f64(input, "maxTokenAgeSeconds"),
            now_ms: get_i64(input, "nowMs"),
        };
        let expected = &case["expected"];
        if get_bool(expected, "ok") {
            let claims = verify_relay_jwt(&verify_input)
                .unwrap_or_else(|error| panic!("verify case {name}: {error}"));
            assert_eq!(claims, claims_of(&expected["claims"]), "verify case {name}");
        } else {
            let error = verify_relay_jwt(&verify_input)
                .err()
                .unwrap_or_else(|| panic!("verify case {name}: expected failure"));
            assert_eq!(
                error.diagnostic_code(),
                get_str(expected, "diagnosticCode"),
                "verify case {name}"
            );
        }
    }
}

#[test]
fn relay_jwt_decode_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let cases = fixture["relayJwt"]["decode"]
        .as_array()
        .unwrap_or_else(|| panic!("relayJwt.decode missing"));
    assert!(!cases.is_empty(), "relayJwt.decode is empty");
    for (index, case) in cases.iter().enumerate() {
        let named = case.get("name").and_then(Value::as_str).map(str::to_owned);
        let name = named.unwrap_or_else(|| format!("decode #{index}"));
        let token = get_str(case, "token");
        let expected = &case["expected"];
        if get_bool(expected, "ok") {
            let claims = decode_relay_jwt(token)
                .unwrap_or_else(|error| panic!("decode case {name}: {error}"));
            assert_eq!(claims, claims_of(&expected["claims"]), "decode case {name}");
        } else {
            let error = decode_relay_jwt(token)
                .err()
                .unwrap_or_else(|| panic!("decode case {name}: expected failure"));
            assert_eq!(
                error.diagnostic_code(),
                get_str(expected, "diagnosticCode"),
                "decode case {name}"
            );
        }
    }
}

#[test]
fn desktop_bootstrap_token_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let section = &fixture["desktopBootstrapToken"];
    assert_eq!(
        get_i64(section, "windowMs"),
        DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS,
        "desktopBootstrapToken.windowMs"
    );
    let current = section["current"]
        .as_array()
        .unwrap_or_else(|| panic!("desktopBootstrapToken.current missing"));
    assert!(
        !current.is_empty(),
        "desktopBootstrapToken.current is empty"
    );
    for (index, case) in current.iter().enumerate() {
        let name = format!(
            "current #{index} secret={:?} nowMs={}",
            case["secret"], case["nowMs"]
        );
        let secret = get_str(case, "secret");
        let now_ms = get_i64(case, "nowMs");
        match case.get("token").and_then(Value::as_str) {
            None => assert_eq!(
                current_desktop_bootstrap_token(secret, now_ms),
                Err(DesktopTokenError::EmptySecret),
                "{name}"
            ),
            Some(expected) => assert_eq!(
                current_desktop_bootstrap_token(secret, now_ms).unwrap(),
                expected,
                "{name}"
            ),
        }
    }
    let is_valid = section["isValid"]
        .as_array()
        .unwrap_or_else(|| panic!("desktopBootstrapToken.isValid missing"));
    assert!(
        !is_valid.is_empty(),
        "desktopBootstrapToken.isValid is empty"
    );
    for (index, case) in is_valid.iter().enumerate() {
        let name = format!(
            "isValid #{index} token={:?} nowMs={}",
            case["token"], case["nowMs"]
        );
        assert_eq!(
            is_valid_desktop_bootstrap_token(
                get_str(case, "secret"),
                get_str(case, "token"),
                get_i64(case, "nowMs"),
            ),
            get_bool(case, "valid"),
            "{name}"
        );
    }
}

#[test]
fn desktop_readiness_proof_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let section = &fixture["desktopReadinessProof"];
    let constants = &section["constants"];
    assert!(
        constants
            .as_object()
            .is_some_and(|object| !object.is_empty()),
        "desktopReadinessProof.constants is empty"
    );
    assert_eq!(
        get_str(constants, "DESKTOP_READINESS_PROOF_PATH"),
        DESKTOP_READINESS_PROOF_PATH,
        "DESKTOP_READINESS_PROOF_PATH"
    );
    assert_eq!(
        get_str(constants, "DESKTOP_READINESS_CHALLENGE_PARAM"),
        DESKTOP_READINESS_CHALLENGE_PARAM,
        "DESKTOP_READINESS_CHALLENGE_PARAM"
    );
    assert_eq!(
        usize::try_from(get_i64(constants, "DESKTOP_READINESS_CHALLENGE_MAX_LENGTH")).unwrap(),
        DESKTOP_READINESS_CHALLENGE_MAX_LENGTH,
        "DESKTOP_READINESS_CHALLENGE_MAX_LENGTH"
    );
    let proofs = section["proofs"]
        .as_array()
        .unwrap_or_else(|| panic!("desktopReadinessProof.proofs missing"));
    assert!(!proofs.is_empty(), "desktopReadinessProof.proofs is empty");
    for (index, case) in proofs.iter().enumerate() {
        let name = format!("proof #{index} challenge={:?}", case["challenge"]);
        assert_eq!(
            desktop_readiness_proof(get_str(case, "secret"), get_str(case, "challenge")).unwrap(),
            get_str(case, "proof"),
            "{name}"
        );
    }
    let is_valid = section["isValid"]
        .as_array()
        .unwrap_or_else(|| panic!("desktopReadinessProof.isValid missing"));
    assert!(
        !is_valid.is_empty(),
        "desktopReadinessProof.isValid is empty"
    );
    for (index, case) in is_valid.iter().enumerate() {
        let name = format!("isValid #{index} proof={:?}", case["proof"]);
        assert_eq!(
            is_valid_desktop_readiness_proof(
                get_str(case, "secret"),
                get_str(case, "challenge"),
                get_str(case, "proof"),
            ),
            get_bool(case, "valid"),
            "{name}"
        );
    }
}

#[test]
fn dpop_thumbprints_match_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let section = &fixture["dpop"];
    assert_eq!(
        get_i64(section, "maxClockSkewSeconds"),
        DPOP_MAX_CLOCK_SKEW_SECONDS,
        "dpop.maxClockSkewSeconds"
    );
    let cases = section["thumbprints"]
        .as_array()
        .unwrap_or_else(|| panic!("dpop.thumbprints missing"));
    assert!(!cases.is_empty(), "dpop.thumbprints is empty");
    for (index, case) in cases.iter().enumerate() {
        let name = format!("thumbprint #{index} x={:?}", case["jwk"]["x"]);
        let jwk: DpopPublicJwk = serde_json::from_value(case["jwk"].clone())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            compute_dpop_jwk_thumbprint(&jwk),
            get_str(case, "thumbprint"),
            "{name}"
        );
    }
}

#[test]
fn dpop_access_token_hashes_match_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let cases = fixture["dpop"]["accessTokenHashes"]
        .as_array()
        .unwrap_or_else(|| panic!("dpop.accessTokenHashes missing"));
    assert!(!cases.is_empty(), "dpop.accessTokenHashes is empty");
    for case in cases {
        let token = get_str(case, "accessToken");
        assert_eq!(
            compute_dpop_access_token_hash(token),
            get_str(case, "hash"),
            "accessTokenHash case {token:?}"
        );
    }
}

#[test]
fn dpop_normalize_htu_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let cases = fixture["dpop"]["normalizeHtu"]
        .as_array()
        .unwrap_or_else(|| panic!("dpop.normalizeHtu missing"));
    assert!(!cases.is_empty(), "dpop.normalizeHtu is empty");
    for case in cases {
        let input = get_str(case, "input");
        let actual = normalize_dpop_htu(input);
        match case.get("output").and_then(Value::as_str) {
            None => assert_eq!(actual, None, "normalizeHtu case {input:?}"),
            Some(expected) => assert_eq!(
                actual.as_deref(),
                Some(expected),
                "normalizeHtu case {input:?}"
            ),
        }
    }
}

#[test]
fn dpop_verify_matches_fixture() {
    let fixture = load_golden_json("wire/crypto.json");
    let cases = fixture["dpop"]["verify"]
        .as_array()
        .unwrap_or_else(|| panic!("dpop.verify missing"));
    assert!(!cases.is_empty(), "dpop.verify is empty");
    for case in cases {
        let name = get_str(case, "name");
        let input = &case["input"];
        let verify_input = DpopVerifyInput {
            proof: input.get("proof").and_then(Value::as_str),
            method: get_str(input, "method"),
            url: get_str(input, "url"),
            now_epoch_seconds: get_i64(input, "nowEpochSeconds"),
            expected_thumbprint: optional_str(input, "expectedThumbprint"),
            expected_access_token: optional_str(input, "expectedAccessToken"),
            max_age_seconds: optional_i64(input, "maxAgeSeconds"),
        };
        let result = verify_dpop_proof(&verify_input);
        let expected = &case["expected"];
        if get_bool(expected, "ok") {
            let DpopVerificationResult::Ok {
                thumbprint,
                jti,
                iat,
            } = result
            else {
                panic!("dpop verify case {name}: expected ok, got {result:?}");
            };
            assert_eq!(
                thumbprint,
                get_str(expected, "thumbprint"),
                "dpop case {name}"
            );
            assert_eq!(jti, get_str(expected, "jti"), "dpop case {name}");
            assert_eq!(iat, get_i64(expected, "iat"), "dpop case {name}");
        } else {
            let DpopVerificationResult::Err { code, reason } = result else {
                panic!("dpop verify case {name}: expected failure, got {result:?}");
            };
            assert_eq!(
                serde_json::to_value(code).unwrap(),
                expected["code"],
                "dpop case {name} code"
            );
            assert_eq!(
                reason,
                get_str(expected, "reason"),
                "dpop case {name} reason"
            );
        }
    }
}

#[test]
fn relay_jwt_sign_verify_round_trip() {
    let fixture = load_golden_json("wire/crypto.json");
    let keys = &fixture["relayJwt"]["keys"];
    let private_key = import_relay_private_key(get_str(keys, "privatePem")).unwrap();
    let public_key = import_relay_public_key(get_str(keys, "publicPem")).unwrap();
    let payload: Claims = serde_json::from_value(json!({
        "iss": "https://relay.t3.codes",
        "aud": "env_golden",
        "sub": "round-trip",
        "iat": 1_800_000_000,
        "exp": 1_800_000_300,
    }))
    .unwrap();
    let token = sign_relay_jwt(&private_key, RELAY_LINK_PROOF_TYP, &payload);
    let claims = verify_relay_jwt(&VerifyRelayJwtInput {
        public_key: &public_key,
        token: &token,
        typ: RELAY_LINK_PROOF_TYP,
        issuer: "https://relay.t3.codes",
        audience: "env_golden",
        max_token_age_seconds: None,
        now_ms: 1_800_000_100_000,
    })
    .unwrap();
    assert_eq!(claims, payload, "round trip");
}
