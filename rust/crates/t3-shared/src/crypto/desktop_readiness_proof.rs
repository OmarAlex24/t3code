//! Desktop readiness proofs ported from `packages/shared/src/desktopReadinessProof.ts`.

use crate::crypto::desktop_bootstrap_token::DesktopTokenError;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use t3_contracts::js::js_trim;

/// Where a backend launched without a control channel proves which launch it belongs to.
pub const DESKTOP_READINESS_PROOF_PATH: &str = "/.well-known/t3/desktop-readiness";
/// Query parameter carrying the readiness challenge.
pub const DESKTOP_READINESS_CHALLENGE_PARAM: &str = "challenge";
/// Maximum challenge length accepted by the protocol.
pub const DESKTOP_READINESS_CHALLENGE_MAX_LENGTH: usize = 128;

fn derive_hex(secret: &str, message: &str) -> Result<String, DesktopTokenError> {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return Err(DesktopTokenError::EmptySecret);
    };
    mac.update(message.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

/// Derive the readiness proof for a secret and challenge.
pub fn desktop_readiness_proof(secret: &str, challenge: &str) -> Result<String, DesktopTokenError> {
    if secret.is_empty() {
        return Err(DesktopTokenError::EmptySecret);
    }
    derive_hex(secret, &format!("t3-desktop-readiness:{challenge}"))
}

/// Check a presented proof against the expected proof, comparing in constant time.
#[must_use]
pub fn is_valid_desktop_readiness_proof(secret: &str, challenge: &str, proof: &str) -> bool {
    if secret.is_empty() {
        return false;
    }
    desktop_readiness_proof(secret, challenge)
        .is_ok_and(|expected| expected.as_bytes().ct_eq(js_trim(proof).as_bytes()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_presented_proof() {
        let proof = desktop_readiness_proof("s", "abc").unwrap();
        assert!(is_valid_desktop_readiness_proof(
            "s",
            "abc",
            &format!(" {proof}\n")
        ));
        assert!(!is_valid_desktop_readiness_proof(
            "s",
            "abc",
            &proof.to_uppercase()
        ));
    }
}
