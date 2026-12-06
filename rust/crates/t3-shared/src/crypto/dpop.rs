//! DPoP proof verification ported from `packages/shared/src/dpop.ts` and `dpopCommon.ts`.

use p256::ecdsa::signature::hazmat::PrehashVerifier;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use t3_contracts::js::js_trim;

use crate::crypto::base64url::{decode_lenient, encode};

/// How far a proof's `iat` may sit from the verifier's clock, in either direction.
pub const DPOP_MAX_CLOCK_SKEW_SECONDS: i64 = 300;

/// The public part of a DPoP signing key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpopPublicJwk {
    /// Key type, always `"EC"`.
    pub kty: String,
    /// Curve, always `"P-256"`.
    pub crv: String,
    /// Base64url x coordinate.
    pub x: String,
    /// Base64url y coordinate.
    pub y: String,
}

/// Why a DPoP proof failed verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DpopVerificationFailureCode {
    /// No proof was presented.
    MissingProof,
    /// The compact JWT structure is invalid.
    MalformedProof,
    /// The proof key does not match the expected thumbprint.
    KeyMismatch,
    /// The proof method does not match the request method.
    MethodMismatch,
    /// The proof URL does not match the request URL.
    UrlMismatch,
    /// The access token hash does not match.
    AccessTokenHashMismatch,
    /// The proof is outside the allowed time window.
    TimeWindow,
    /// The signature does not verify.
    InvalidSignature,
    /// The proof could not be decoded or parsed.
    InvalidProof,
}

/// Outcome of verifying a DPoP proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DpopVerificationResult {
    /// The proof verified.
    Ok {
        /// RFC 7638 thumbprint of the proof key.
        thumbprint: String,
        /// Proof identifier.
        jti: String,
        /// Issued-at time in epoch seconds.
        iat: i64,
    },
    /// The proof failed verification.
    Err {
        /// Failure code.
        code: DpopVerificationFailureCode,
        /// Human-readable reason.
        reason: &'static str,
    },
}

/// Inputs for `verify_dpop_proof`.
pub struct DpopVerifyInput<'a> {
    /// The presented proof, if any.
    pub proof: Option<&'a str>,
    /// The request HTTP method.
    pub method: &'a str,
    /// The request URL.
    pub url: &'a str,
    /// Verifier clock in epoch seconds.
    pub now_epoch_seconds: i64,
    /// Expected key thumbprint, when pinned.
    pub expected_thumbprint: Option<&'a str>,
    /// Expected access token, when the proof must carry an `ath`.
    pub expected_access_token: Option<&'a str>,
    /// Maximum proof age in seconds; defaults to `DPOP_MAX_CLOCK_SKEW_SECONDS`.
    pub max_age_seconds: Option<i64>,
}

/// Normalize a DPoP `htu`: parse as a URL, drop fragment and query, re-serialize.
#[must_use]
pub fn normalize_dpop_htu(url: &str) -> Option<String> {
    let mut parsed = url::Url::parse(url).ok()?;
    parsed.set_fragment(None);
    parsed.set_query(None);
    Some(parsed.to_string())
}

fn js_string(value: &str) -> String {
    Value::String(value.to_owned()).to_string()
}

/// RFC 7638 thumbprint of a public JWK over the stable `{crv, kty, x, y}` string.
#[must_use]
pub fn compute_dpop_jwk_thumbprint(jwk: &DpopPublicJwk) -> String {
    let input = format!(
        "{{\"crv\":{},\"kty\":{},\"x\":{},\"y\":{}}}",
        js_string(&jwk.crv),
        js_string(&jwk.kty),
        js_string(&jwk.x),
        js_string(&jwk.y),
    );
    encode(&Sha256::digest(input.as_bytes()))
}

/// Hash an access token for the DPoP `ath` claim.
#[must_use]
pub fn compute_dpop_access_token_hash(access_token: &str) -> String {
    encode(&Sha256::digest(access_token.as_bytes()))
}

fn non_empty_string(value: &Value) -> Option<&str> {
    let value = value.as_str()?;
    (!value.is_empty()).then_some(value)
}

// Accepts any JSON number that is a safe integer, matching effect's Schema.Int.
#[allow(clippy::cast_possible_truncation)] // value verified to be a JSON-safe integer
fn safe_integer_i64(value: &Value) -> Option<i64> {
    if !value.is_number() {
        return None;
    }
    let number = value.as_f64()?;
    if number.fract() != 0.0 || number.abs() >= 9_007_199_254_740_992.0 {
        return None;
    }
    Some(number as i64)
}

struct DpopHeader {
    jwk: DpopPublicJwk,
}

fn parse_header(value: &Value) -> Option<DpopHeader> {
    let object = value.as_object()?;
    if object.get("typ")?.as_str()? != "dpop+jwt" {
        return None;
    }
    if object.get("alg")?.as_str()? != "ES256" {
        return None;
    }
    let jwk = object.get("jwk")?.as_object()?;
    if jwk.contains_key("d") {
        return None;
    }
    let kty = jwk.get("kty")?.as_str()?;
    let crv = jwk.get("crv")?.as_str()?;
    if kty != "EC" || crv != "P-256" {
        return None;
    }
    let x = non_empty_string(jwk.get("x")?)?;
    let y = non_empty_string(jwk.get("y")?)?;
    Some(DpopHeader {
        jwk: DpopPublicJwk {
            kty: kty.to_owned(),
            crv: crv.to_owned(),
            x: x.to_owned(),
            y: y.to_owned(),
        },
    })
}

struct DpopPayload {
    htm: String,
    htu: String,
    jti: String,
    iat: i64,
    ath: Option<String>,
}

fn parse_payload(value: &Value) -> Option<DpopPayload> {
    let object = value.as_object()?;
    let htm = non_empty_string(object.get("htm")?)?.to_owned();
    let htu = non_empty_string(object.get("htu")?)?.to_owned();
    let jti = non_empty_string(object.get("jti")?)?.to_owned();
    let iat = safe_integer_i64(object.get("iat")?)?;
    let ath = match object.get("ath") {
        None => None,
        Some(value) => Some(value.as_str()?.to_owned()),
    };
    Some(DpopPayload {
        htm,
        htu,
        jti,
        iat,
        ath,
    })
}

fn coordinate(value: &str) -> Option<Vec<u8>> {
    let bytes = decode_lenient(value)?;
    (bytes.len() == 32).then_some(bytes)
}

fn failure(code: DpopVerificationFailureCode, reason: &'static str) -> DpopVerificationResult {
    DpopVerificationResult::Err { code, reason }
}

fn invalid_proof() -> DpopVerificationResult {
    failure(
        DpopVerificationFailureCode::InvalidProof,
        "Invalid DPoP proof.",
    )
}

fn invalid_signature() -> DpopVerificationResult {
    failure(
        DpopVerificationFailureCode::InvalidSignature,
        "Invalid DPoP signature.",
    )
}

fn decode_json_parts(parts: &[&str]) -> Result<(Value, Value), DpopVerificationResult> {
    let header_bytes = decode_lenient(parts[0]).ok_or_else(invalid_proof)?;
    let payload_bytes = decode_lenient(parts[1]).ok_or_else(invalid_proof)?;
    let header = serde_json::from_str(&String::from_utf8_lossy(&header_bytes)).map_err(|_| {
        failure(
            DpopVerificationFailureCode::MalformedProof,
            "Invalid DPoP JWT header.",
        )
    })?;
    let payload = serde_json::from_str(&String::from_utf8_lossy(&payload_bytes)).map_err(|_| {
        failure(
            DpopVerificationFailureCode::MalformedProof,
            "Invalid DPoP JWT payload.",
        )
    })?;
    Ok((header, payload))
}

fn check_proof_claims(
    input: &DpopVerifyInput<'_>,
    jwk: &DpopPublicJwk,
    payload: &DpopPayload,
) -> Option<DpopVerificationResult> {
    let thumbprint = compute_dpop_jwk_thumbprint(jwk);
    if let Some(expected) = input.expected_thumbprint
        && !expected.is_empty()
        && expected != thumbprint
    {
        return Some(failure(
            DpopVerificationFailureCode::KeyMismatch,
            "DPoP key thumbprint mismatch.",
        ));
    }
    if payload.htm.to_uppercase() != input.method.to_uppercase() {
        return Some(failure(
            DpopVerificationFailureCode::MethodMismatch,
            "DPoP method mismatch.",
        ));
    }
    match normalize_dpop_htu(input.url) {
        Some(normalized) if normalized == payload.htu => {}
        _ => {
            return Some(failure(
                DpopVerificationFailureCode::UrlMismatch,
                "DPoP URL mismatch.",
            ));
        }
    }
    if let Some(access_token) = input.expected_access_token
        && !access_token.is_empty()
    {
        let expected_hash = compute_dpop_access_token_hash(access_token);
        if payload.ath.as_deref() != Some(expected_hash.as_str()) {
            return Some(failure(
                DpopVerificationFailureCode::AccessTokenHashMismatch,
                "DPoP access token hash mismatch.",
            ));
        }
    }
    None
}

fn verify_signature(parts: &[&str], jwk: &DpopPublicJwk) -> Result<(), DpopVerificationResult> {
    let signature_bytes = decode_lenient(parts[2]).ok_or_else(invalid_proof)?;
    let (Some(x), Some(y)) = (coordinate(&jwk.x), coordinate(&jwk.y)) else {
        return Err(invalid_proof());
    };
    let mut point = vec![0x04u8];
    point.extend_from_slice(&x);
    point.extend_from_slice(&y);
    let verifying_key =
        p256::ecdsa::VerifyingKey::from_sec1_bytes(&point).map_err(|_| invalid_signature())?;
    let signature =
        p256::ecdsa::Signature::from_slice(&signature_bytes).map_err(|_| invalid_signature())?;
    let digest = Sha256::digest(format!("{}.{}", parts[0], parts[1]).as_bytes());
    let verified = verifying_key.verify_prehash(&digest, &signature).is_ok()
        || signature
            .normalize_s()
            .is_some_and(|normalized| verifying_key.verify_prehash(&digest, &normalized).is_ok());
    if !verified {
        return Err(invalid_signature());
    }
    Ok(())
}

/// Verify a DPoP proof against the request it should authorize.
#[must_use]
pub fn verify_dpop_proof(input: &DpopVerifyInput<'_>) -> DpopVerificationResult {
    let Some(proof) = input.proof.filter(|proof| !js_trim(proof).is_empty()) else {
        return failure(
            DpopVerificationFailureCode::MissingProof,
            "Missing DPoP proof.",
        );
    };
    let parts: Vec<&str> = proof.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|part| part.is_empty()) {
        return failure(
            DpopVerificationFailureCode::MalformedProof,
            "Invalid DPoP compact JWT.",
        );
    }
    let (header_value, payload_value) = match decode_json_parts(&parts) {
        Ok(decoded) => decoded,
        Err(result) => return result,
    };
    let Some(header) = parse_header(&header_value) else {
        return failure(
            DpopVerificationFailureCode::MalformedProof,
            "Invalid DPoP JWT header.",
        );
    };
    let Some(payload) = parse_payload(&payload_value) else {
        return failure(
            DpopVerificationFailureCode::MalformedProof,
            "Invalid DPoP JWT payload.",
        );
    };
    if let Some(result) = check_proof_claims(input, &header.jwk, &payload) {
        return result;
    }
    if let Err(result) = verify_signature(&parts, &header.jwk) {
        return result;
    }
    let max_age = input.max_age_seconds.unwrap_or(DPOP_MAX_CLOCK_SKEW_SECONDS);
    // A negative maxAge matches TS `Math.abs(now - iat) > maxAge`, which is always true.
    if max_age < 0 || input.now_epoch_seconds.abs_diff(payload.iat) > max_age.unsigned_abs() {
        return failure(
            DpopVerificationFailureCode::TimeWindow,
            "DPoP proof is outside the allowed time window.",
        );
    }
    DpopVerificationResult::Ok {
        thumbprint: compute_dpop_jwk_thumbprint(&header.jwk),
        jti: payload.jti,
        iat: payload.iat,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_parity_harness::load_golden_json;

    fn golden_valid_proof() -> (serde_json::Value, serde_json::Value) {
        let fixture = load_golden_json("wire/crypto.json");
        let case = fixture["dpop"]["verify"]
            .as_array()
            .expect("verify cases")
            .iter()
            .find(|case| {
                case["name"] == "valid" && case["expected"]["ok"] == serde_json::json!(true)
            })
            .expect("golden valid dpop case")
            .clone();
        (case["input"].clone(), case["expected"].clone())
    }

    #[test]
    fn negative_max_age_always_fails_time_window() {
        let (input, expected) = golden_valid_proof();
        let proof = input["proof"].as_str().expect("proof");
        let now = input["nowEpochSeconds"].as_i64().expect("now");
        let iat = expected["iat"].as_i64().expect("iat");
        assert_eq!(now, iat);
        for max_age in [Some(-1i64), Some(i64::MIN)] {
            let result = verify_dpop_proof(&DpopVerifyInput {
                proof: Some(proof),
                method: input["method"].as_str().expect("method"),
                url: input["url"].as_str().expect("url"),
                now_epoch_seconds: now,
                expected_thumbprint: None,
                expected_access_token: None,
                max_age_seconds: max_age,
            });
            let DpopVerificationResult::Err { code, .. } = result else {
                panic!("max_age {max_age:?}: expected failure, got {result:?}");
            };
            assert_eq!(
                code,
                DpopVerificationFailureCode::TimeWindow,
                "max_age {max_age:?}"
            );
        }
    }
}
