//! Desktop bootstrap tokens ported from `packages/shared/src/desktopBootstrapToken.ts`.

use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// How long a bootstrap token window lasts, in milliseconds.
pub const DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS: i64 = 12 * 60 * 60 * 1000;

/// A desktop token failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DesktopTokenError {
    /// The secret must not be empty.
    #[error("secret must not be empty")]
    EmptySecret,
}

fn derive_hex(secret: &str, message: &str) -> Result<String, DesktopTokenError> {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return Err(DesktopTokenError::EmptySecret);
    };
    mac.update(message.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}

fn window_token(secret: &str, window: i64) -> Result<String, DesktopTokenError> {
    derive_hex(secret, &format!("t3-desktop-bootstrap:{window}"))
}

/// Derive the current bootstrap token for a secret at `now_ms`.
pub fn current_desktop_bootstrap_token(
    secret: &str,
    now_ms: i64,
) -> Result<String, DesktopTokenError> {
    if secret.is_empty() {
        return Err(DesktopTokenError::EmptySecret);
    }
    let window = now_ms.div_euclid(DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS);
    window_token(secret, window)
}

/// Check a presented token against the previous, current, and next windows.
#[must_use]
pub fn is_valid_desktop_bootstrap_token(secret: &str, token: &str, now_ms: i64) -> bool {
    if secret.is_empty() {
        return false;
    }
    let window = now_ms.div_euclid(DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS);
    let presented = token.as_bytes();
    [window - 1, window, window + 1].into_iter().any(|window| {
        window_token(secret, window)
            .is_ok_and(|expected| expected.as_bytes().ct_eq(presented).into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_secret() {
        assert_eq!(
            current_desktop_bootstrap_token("", 0),
            Err(DesktopTokenError::EmptySecret)
        );
        assert!(!is_valid_desktop_bootstrap_token("", "abc", 0));
    }

    #[test]
    fn accepts_neighbouring_windows() {
        let token = current_desktop_bootstrap_token("s", 43_200_000).unwrap();
        assert!(is_valid_desktop_bootstrap_token("s", &token, 43_200_000));
        assert!(is_valid_desktop_bootstrap_token("s", &token, 0));
        assert!(is_valid_desktop_bootstrap_token("s", &token, 86_400_000));
        assert!(!is_valid_desktop_bootstrap_token("s", &token, 129_600_000));
    }
}
