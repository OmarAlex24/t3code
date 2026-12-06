//! Relay JWT signing and verification ported from `packages/shared/src/relayJwt.ts`.

use ed25519_dalek::{
    Signature, Signer, SigningKey, Verifier, VerifyingKey,
    pkcs8::{DecodePrivateKey, DecodePublicKey},
};
use serde_json::{Map, Value};
use t3_contracts::js::js_trim;

use crate::crypto::base64url::{decode_canonical, encode};

/// JWT `typ` for relay link proof requests.
pub const RELAY_LINK_PROOF_TYP: &str = "t3-env-link+jwt";
/// JWT `typ` for cloud mint requests.
pub const RELAY_MINT_REQUEST_TYP: &str = "t3-cloud-mint+jwt";
/// JWT `typ` for cloud health requests.
pub const RELAY_HEALTH_REQUEST_TYP: &str = "t3-cloud-health+jwt";
/// JWT `typ` for env mint responses.
pub const RELAY_MINT_RESPONSE_TYP: &str = "t3-env-mint+jwt";
/// JWT `typ` for env health responses.
pub const RELAY_HEALTH_RESPONSE_TYP: &str = "t3-env-health+jwt";
/// JWT `typ` for env activity publish messages.
pub const RELAY_ACTIVITY_PUBLISH_TYP: &str = "t3-env-activity+jwt";
/// JWT `typ` for managed tunnel recovery messages.
pub const RELAY_MANAGED_TUNNEL_RECOVERY_TYP: &str = "t3-env-managed-tunnel-recovery+jwt";
/// JWT `typ` for relay hook delivery messages.
pub const RELAY_HOOK_DELIVERY_TYP: &str = "t3-relay-hook-delivery+jwt";
/// Header that marks relay hook delivery messages.
pub const RELAY_HOOK_DELIVERY_HEADER: &str = "x-t3-relay-delivery";

const ALLOWED_ALGS: [&str; 13] = [
    "HS256", "HS384", "HS512", "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256",
    "ES384", "ES512", "EdDSA",
];

/// Which relay JWT operation produced an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayJwtOperation {
    /// Signing a token.
    Sign,
    /// Verifying a token.
    Verify,
    /// Decoding a token without verification.
    Decode,
}

/// A relay JWT failure carrying the operation and a diagnostic code.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Failed to {operation:?} relay JWT ({code}).")]
pub struct RelayJwtError {
    /// The operation that failed.
    pub operation: RelayJwtOperation,
    /// Machine-readable diagnostic code.
    pub code: String,
}

impl RelayJwtError {
    /// The diagnostic code, mirroring `RelayJwtError.diagnosticCode` in TypeScript.
    #[must_use]
    pub fn diagnostic_code(&self) -> &str {
        &self.code
    }
}

/// A JWT claims object.
pub type Claims = Map<String, Value>;

/// Trim a relay issuer and strip every trailing `/`.
#[must_use]
pub fn normalize_relay_issuer(value: &str) -> String {
    js_trim(value).trim_end_matches('/').to_owned()
}

fn normalize_pem(pem: &str) -> String {
    js_trim(&pem.replace("\\n", "\n")).to_owned()
}

fn error(operation: RelayJwtOperation, code: &str) -> RelayJwtError {
    RelayJwtError {
        operation,
        code: code.to_owned(),
    }
}

fn invalid_token(operation: RelayJwtOperation) -> RelayJwtError {
    error(operation, "InvalidToken")
}

/// Parse a PKCS#8 PEM Ed25519 relay signing key.
pub fn import_relay_private_key(pem: &str) -> Result<SigningKey, RelayJwtError> {
    SigningKey::from_pkcs8_pem(&normalize_pem(pem))
        .map_err(|_| error(RelayJwtOperation::Sign, "InvalidKey"))
}

/// Parse an SPKI PEM Ed25519 relay verification key.
pub fn import_relay_public_key(pem: &str) -> Result<VerifyingKey, RelayJwtError> {
    VerifyingKey::from_public_key_pem(&normalize_pem(pem))
        .map_err(|_| error(RelayJwtOperation::Verify, "InvalidKey"))
}

/// Sign a relay JWT with an Ed25519 key.
#[must_use]
pub fn sign_relay_jwt(key: &SigningKey, typ: &str, payload: &Claims) -> String {
    let header = format!(
        "{{\"alg\":\"EdDSA\",\"typ\":{}}}",
        Value::String(typ.to_owned())
    );
    let header_segment = encode(header.as_bytes());
    let payload_text = serde_json::to_string(payload).unwrap_or_default();
    let payload_segment = encode(payload_text.as_bytes());
    let signing_input = format!("{header_segment}.{payload_segment}");
    let signature = key.sign(signing_input.as_bytes());
    format!(
        "{header_segment}.{payload_segment}.{}",
        encode(&signature.to_bytes())
    )
}

struct ParsedToken {
    header: Claims,
    payload: Vec<u8>,
    signature: Vec<u8>,
    signing_input: Vec<u8>,
}

fn parse_token(token: &str, operation: RelayJwtOperation) -> Result<ParsedToken, RelayJwtError> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(invalid_token(operation));
    }
    let header_bytes = decode_canonical(parts[0]).ok_or_else(|| invalid_token(operation))?;
    let payload = decode_canonical(parts[1]).ok_or_else(|| invalid_token(operation))?;
    let signature = decode_canonical(parts[2]).ok_or_else(|| invalid_token(operation))?;
    let header_text = std::str::from_utf8(&header_bytes).map_err(|_| invalid_token(operation))?;
    let header: Value = serde_json::from_str(header_text).map_err(|_| invalid_token(operation))?;
    let header = header
        .as_object()
        .ok_or_else(|| invalid_token(operation))?
        .clone();
    if header.contains_key("crit") || header.contains_key("b64") {
        return Err(invalid_token(operation));
    }
    let alg = header
        .get("alg")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_token(operation))?;
    if !ALLOWED_ALGS.contains(&alg) {
        return Err(invalid_token(operation));
    }
    for key in ["kid", "typ", "cty"] {
        if let Some(value) = header.get(key)
            && !value.is_string()
        {
            return Err(invalid_token(operation));
        }
    }
    Ok(ParsedToken {
        header,
        payload,
        signature,
        signing_input: format!("{}.{}", parts[0], parts[1]).into_bytes(),
    })
}

fn payload_claims(bytes: &[u8], operation: RelayJwtOperation) -> Result<Claims, RelayJwtError> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid_token(operation))?;
    let value: Value = serde_json::from_str(text).map_err(|_| invalid_token(operation))?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| invalid_token(operation))
}

fn claim_error(claim: &str, reason: &str) -> RelayJwtError {
    error(
        RelayJwtOperation::Verify,
        &format!("ClaimValidationFailed.{claim}.{reason}"),
    )
}

fn finite_number(claims: &Claims, claim: &str) -> Option<f64> {
    claims
        .get(claim)?
        .as_f64()
        .filter(|number| number.is_finite())
}

fn media_type(value: &str) -> String {
    let lower = value.to_lowercase();
    if lower.contains('/') {
        lower
    } else {
        format!("application/{lower}")
    }
}

/// Inputs for `verify_relay_jwt`.
pub struct VerifyRelayJwtInput<'a> {
    /// Ed25519 key to verify the signature with.
    pub public_key: &'a VerifyingKey,
    /// The compact JWT to verify.
    pub token: &'a str,
    /// Expected `typ` value.
    pub typ: &'a str,
    /// Expected `iss` claim.
    pub issuer: &'a str,
    /// Expected `aud` claim value.
    pub audience: &'a str,
    /// Maximum token age in seconds; defaults to 300.
    pub max_token_age_seconds: Option<f64>,
    /// Verifier clock in milliseconds since the epoch.
    pub now_ms: i64,
}

/// Verify an EdDSA relay JWT and return its claims.
pub fn verify_relay_jwt(input: &VerifyRelayJwtInput<'_>) -> Result<Claims, RelayJwtError> {
    let parsed = parse_token(input.token, RelayJwtOperation::Verify)?;
    if parsed.header.get("alg").and_then(Value::as_str) != Some("EdDSA") {
        return Err(error(RelayJwtOperation::Verify, "AlgorithmNotAllowed"));
    }
    let signature_bytes: [u8; 64] = parsed
        .signature
        .as_slice()
        .try_into()
        .map_err(|_| error(RelayJwtOperation::Verify, "SignatureVerificationFailed"))?;
    let signature = Signature::from_bytes(&signature_bytes);
    if input
        .public_key
        .verify(&parsed.signing_input, &signature)
        .is_err()
    {
        return Err(error(
            RelayJwtOperation::Verify,
            "SignatureVerificationFailed",
        ));
    }
    let claims = payload_claims(&parsed.payload, RelayJwtOperation::Verify)?;

    for claim in ["iss", "sub"] {
        if let Some(value) = claims.get(claim)
            && !value.is_string()
        {
            return Err(claim_error(claim, "invalid"));
        }
    }
    if let Some(value) = claims.get("aud") {
        let valid = match value {
            Value::String(_) => true,
            Value::Array(items) => items.iter().all(Value::is_string),
            _ => false,
        };
        if !valid {
            return Err(claim_error("aud", "invalid"));
        }
    }
    for claim in ["exp", "nbf", "iat"] {
        if let Some(value) = claims.get(claim)
            && value.as_f64().is_none_or(|number| !number.is_finite())
        {
            return Err(claim_error(claim, "invalid"));
        }
    }
    if let Some(value) = claims.get("jti")
        && !value.is_string()
    {
        return Err(claim_error("jti", "invalid"));
    }

    let Some(issuer) = claims.get("iss").and_then(Value::as_str) else {
        return Err(claim_error("iss", "missing"));
    };
    if issuer != input.issuer {
        return Err(claim_error("iss", "mismatch"));
    }
    let audience_ok = match claims.get("aud") {
        None => return Err(claim_error("aud", "missing")),
        Some(Value::String(value)) => value == input.audience,
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .any(|value| value == input.audience),
        Some(_) => false,
    };
    if !audience_ok {
        return Err(claim_error("aud", "mismatch"));
    }
    let header_typ = parsed.header.get("typ").and_then(Value::as_str);
    if header_typ.is_none_or(|header_typ| media_type(header_typ) != media_type(input.typ)) {
        return Err(claim_error("typ", "mismatch"));
    }

    // The verifier clock converts to f64 like the TypeScript original, where JS numbers are f64.
    #[allow(clippy::cast_precision_loss)]
    let now = (input.now_ms as f64 / 1000.0).floor();
    let tolerance = 60.0;
    if let Some(exp) = finite_number(&claims, "exp")
        && exp <= now - tolerance
    {
        return Err(claim_error("exp", "expired"));
    }
    if let Some(nbf) = finite_number(&claims, "nbf")
        && nbf > now + tolerance
    {
        return Err(claim_error("nbf", "notYetValid"));
    }
    let Some(iat) = finite_number(&claims, "iat") else {
        return Err(claim_error("iat", "missing"));
    };
    if iat > now + tolerance {
        return Err(claim_error("iat", "future"));
    }
    let max_age = input.max_token_age_seconds.unwrap_or(300.0);
    if now - iat - tolerance > max_age {
        return Err(claim_error("iat", "tooOld"));
    }
    Ok(claims)
}

/// Decode a relay JWT without verifying its signature. Never authorize on the result.
pub fn decode_relay_jwt(token: &str) -> Result<Claims, RelayJwtError> {
    let parsed = parse_token(token, RelayJwtOperation::Decode)?;
    payload_claims(&parsed.payload, RelayJwtOperation::Decode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_issuer() {
        assert_eq!(
            normalize_relay_issuer("https://relay.t3.codes///"),
            "https://relay.t3.codes"
        );
        assert_eq!(normalize_relay_issuer("/"), "");
        assert_eq!(normalize_relay_issuer(""), "");
    }

    // Ed25519 seed bytes [0..32]; the token below is signed with this key.
    const TEST_SIGNING_KEY_BYTES: [u8; 32] = [
        1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
        26, 27, 28, 29, 30, 31, 32,
    ];

    #[test]
    fn verify_requires_typ_header() {
        let signing_key = SigningKey::from_bytes(&TEST_SIGNING_KEY_BYTES);
        let public_key = signing_key.verifying_key();
        let header_segment = encode(br#"{"alg":"EdDSA"}"#);
        let payload_segment =
            encode(br#"{"iss":"https://relay.t3.codes","aud":"env","iat":1800000000}"#);
        let signing_input = format!("{header_segment}.{payload_segment}");
        let signature = signing_key.sign(signing_input.as_bytes());
        let token = format!(
            "{header_segment}.{payload_segment}.{}",
            encode(&signature.to_bytes())
        );
        let result = verify_relay_jwt(&VerifyRelayJwtInput {
            public_key: &public_key,
            token: &token,
            typ: RELAY_LINK_PROOF_TYP,
            issuer: "https://relay.t3.codes",
            audience: "env",
            max_token_age_seconds: None,
            now_ms: 1_800_000_100_000,
        });
        assert_eq!(result, Err(claim_error("typ", "mismatch")));
    }

    #[test]
    fn verify_accepts_matching_typ_header() {
        let signing_key = SigningKey::from_bytes(&TEST_SIGNING_KEY_BYTES);
        let public_key = signing_key.verifying_key();
        let payload: Claims = serde_json::from_value(serde_json::json!({
            "iss": "https://relay.t3.codes",
            "aud": "env",
            "iat": 1_800_000_000,
        }))
        .expect("claims");
        let token = sign_relay_jwt(&signing_key, RELAY_LINK_PROOF_TYP, &payload);
        let claims = verify_relay_jwt(&VerifyRelayJwtInput {
            public_key: &public_key,
            token: &token,
            typ: RELAY_LINK_PROOF_TYP,
            issuer: "https://relay.t3.codes",
            audience: "env",
            max_token_age_seconds: None,
            now_ms: 1_800_000_100_000,
        })
        .expect("verify");
        assert_eq!(claims, payload);
    }
}
