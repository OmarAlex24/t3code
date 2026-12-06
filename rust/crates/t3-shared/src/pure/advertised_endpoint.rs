//! Normalizes advertised endpoint URLs and builds the advertised endpoint record.

use serde_json::{Map, Value};
use url::Url;

/// Raised when a base URL is unparseable or not HTTP(S).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    /// The input is not a URL at all.
    #[error("Invalid URL")]
    InvalidUrl,
    /// The URL scheme is neither HTTP nor HTTPS after `ws`/`wss` mapping.
    #[error("Endpoint must use HTTP or HTTPS. Received {0}")]
    UnsupportedProtocol(String),
}

/// Normalizes an HTTP(S) base URL, mapping `ws`/`wss` schemes and stripping path, query, fragment.
pub fn normalize_http_base_url(raw: &str) -> Result<String, EndpointError> {
    let mut url = Url::parse(raw).map_err(|_| EndpointError::InvalidUrl)?;
    match url.scheme() {
        "ws" => url
            .set_scheme("http")
            .map_err(|()| EndpointError::InvalidUrl)?,
        "wss" => url
            .set_scheme("https")
            .map_err(|()| EndpointError::InvalidUrl)?,
        _ => {}
    }
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(EndpointError::UnsupportedProtocol(format!(
            "{}:",
            url.scheme()
        )));
    }
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

/// Derives the WebSocket base URL from an HTTP(S) base URL.
pub fn derive_ws_base_url(http_base_url: &str) -> Result<String, EndpointError> {
    let mut url = Url::parse(&normalize_http_base_url(http_base_url)?)
        .map_err(|_| EndpointError::InvalidUrl)?;
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme)
        .map_err(|()| EndpointError::InvalidUrl)?;
    Ok(url.to_string())
}

/// Builds an advertised endpoint record from its creation input.
pub fn create_advertised_endpoint(input: &Map<String, Value>) -> Result<Value, EndpointError> {
    let http_base_url = normalize_http_base_url(
        input
            .get("httpBaseUrl")
            .and_then(Value::as_str)
            .ok_or(EndpointError::InvalidUrl)?,
    )?;
    let ws_base_url = derive_ws_base_url(&http_base_url)?;
    let hosted_https_app = if let Some(value) = input
        .get("hostedHttpsCompatibility")
        .filter(|value| !value.is_null())
    {
        value.clone()
    } else {
        let scheme = Url::parse(&http_base_url)
            .map_err(|_| EndpointError::InvalidUrl)?
            .scheme()
            .to_string();
        Value::String(if scheme == "http" {
            "mixed-content-blocked".to_string()
        } else {
            "unknown".to_string()
        })
    };
    let mut out = Map::new();
    out.insert(
        "id".to_string(),
        input.get("id").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "label".to_string(),
        input.get("label").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "provider".to_string(),
        input.get("provider").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "httpBaseUrl".to_string(),
        Value::String(http_base_url.clone()),
    );
    out.insert("wsBaseUrl".to_string(), Value::String(ws_base_url));
    out.insert(
        "reachability".to_string(),
        input.get("reachability").cloned().unwrap_or(Value::Null),
    );
    let mut compatibility = Map::new();
    compatibility.insert("hostedHttpsApp".to_string(), hosted_https_app);
    compatibility.insert(
        "desktopApp".to_string(),
        Value::String("compatible".to_string()),
    );
    out.insert("compatibility".to_string(), Value::Object(compatibility));
    out.insert(
        "source".to_string(),
        input.get("source").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "status".to_string(),
        input
            .get("status")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| Value::String("available".to_string())),
    );
    if let Some(is_default) = input.get("isDefault") {
        out.insert("isDefault".to_string(), is_default.clone());
    }
    if let Some(description) = input.get("description") {
        out.insert("description".to_string(), description.clone());
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // JS `??` treats an explicit null like a missing key.
    #[test]
    fn explicit_nulls_behave_like_missing_keys() {
        let base: Map<String, Value> = serde_json::from_value(json!({
            "httpBaseUrl": "https://example.com",
            "id": "ep-1",
        }))
        .expect("input map");
        let without = create_advertised_endpoint(&base).expect("base");
        let with_nulls: Map<String, Value> = serde_json::from_value(json!({
            "httpBaseUrl": "https://example.com",
            "id": "ep-1",
            "hostedHttpsCompatibility": null,
            "status": null,
        }))
        .expect("input map with nulls");
        let with_nulls_out = create_advertised_endpoint(&with_nulls).expect("nulls");
        assert_eq!(with_nulls_out, without);
    }
}
