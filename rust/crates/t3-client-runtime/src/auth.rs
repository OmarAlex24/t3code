//! The server endpoint and the HTTP half of authentication: the OAuth token exchange that turns a
//! bootstrap credential into the bearer the WebSocket upgrade carries.

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::header;
use t3_contracts::auth::{
    AUTH_ACCESS_TOKEN_TYPE, AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE, AUTH_TOKEN_EXCHANGE_GRANT_TYPE,
};
use t3_contracts::environment::{
    ORCHESTRATION_PROTOCOL_QUERY_PARAM, ORCHESTRATION_PROTOCOL_VERSION_TEXT,
};

use crate::error::ClientError;

/// Where a T3 Code server answers: one HTTP origin whose `/ws` path carries the RPC socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEndpoint {
    origin: url::Url,
}

impl ServerEndpoint {
    /// Parses an `http://host:port` origin; any path, query or fragment is dropped.
    pub fn parse(raw: &str) -> Result<Self, ClientError> {
        let mut origin =
            url::Url::parse(raw).map_err(|error| ClientError::InvalidUrl(error.to_string()))?;
        if origin.scheme() != "http" {
            // TLS origins need a TLS connector this runtime does not carry yet.
            return Err(ClientError::InvalidUrl(format!(
                "{raw}: only http:// origins are supported"
            )));
        }
        if origin.host_str().is_none() {
            return Err(ClientError::InvalidUrl(format!("{raw}: no host")));
        }
        origin.set_path("/");
        origin.set_query(None);
        origin.set_fragment(None);
        Ok(Self { origin })
    }

    /// The `host:port` authority, for the HTTP `Host` header and the TCP connect.
    #[must_use]
    pub fn authority(&self) -> String {
        let host = self.origin.host_str().unwrap_or("127.0.0.1");
        let port = self.origin.port_or_known_default().unwrap_or(80);
        format!("{host}:{port}")
    }

    /// The RPC socket URL with the orchestration protocol the server requires.
    #[must_use]
    pub fn ws_url(&self) -> String {
        format!(
            "ws://{}/ws?{ORCHESTRATION_PROTOCOL_QUERY_PARAM}={ORCHESTRATION_PROTOCOL_VERSION_TEXT}",
            self.authority()
        )
    }

    /// The HTTP origin, ending in `/`.
    #[must_use]
    pub fn origin(&self) -> &str {
        self.origin.as_str()
    }
}

/// A bearer credential the server issued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessToken {
    /// The bearer token.
    pub token: String,
    /// Seconds until it expires, when the server said.
    pub expires_in: Option<u64>,
    /// The granted scopes, space separated.
    pub scope: String,
}

/// One HTTP answer: status and body text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpAnswer {
    /// The HTTP status code.
    pub status: u16,
    /// The body, decoded as UTF-8 (lossy).
    pub body: String,
}

/// Sends one HTTP/1.1 request over a fresh connection and reads the whole answer.
pub async fn http_request(
    endpoint: &ServerEndpoint,
    method: hyper::Method,
    path_and_query: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> Result<HttpAnswer, ClientError> {
    let authority = endpoint.authority();
    let stream = tokio::net::TcpStream::connect(&authority)
        .await
        .map_err(|error| ClientError::Http(format!("connect {authority}: {error}")))?;
    let (mut sender, connection) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .map_err(|error| ClientError::Http(error.to_string()))?;
    let driver = tokio::spawn(connection);
    let mut request = hyper::Request::builder()
        .method(method)
        .uri(path_and_query)
        .header(header::HOST, authority.as_str());
    if let Some(content_type) = content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    let request = request
        .body(Full::new(Bytes::from(body)))
        .map_err(|error| ClientError::Http(error.to_string()))?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|error| ClientError::Http(error.to_string()))?;
    let status = response.status().as_u16();
    let body = response
        .into_body()
        .collect()
        .await
        .map_err(|error| ClientError::Http(error.to_string()))?
        .to_bytes();
    driver.abort();
    Ok(HttpAnswer {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

/// The `application/x-www-form-urlencoded` body of a bootstrap token exchange.
#[must_use]
pub fn bootstrap_exchange_form(bootstrap_token: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", AUTH_TOKEN_EXCHANGE_GRANT_TYPE)
        .append_pair("subject_token", bootstrap_token)
        .append_pair("subject_token_type", AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE)
        .append_pair("requested_token_type", AUTH_ACCESS_TOKEN_TYPE)
        .finish()
}

/// Decodes the `/oauth/token` success body.
pub fn decode_access_token(body: &str) -> Result<AccessToken, ClientError> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|error| ClientError::decode("access token", error))?;
    let token = value
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| ClientError::decode("access token", "no access_token"))?;
    Ok(AccessToken {
        token: token.to_owned(),
        expires_in: value.get("expires_in").and_then(serde_json::Value::as_u64),
        scope: value
            .get("scope")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })
}

/// `POST /oauth/token`: exchanges a desktop bootstrap credential for a bearer access token.
pub async fn exchange_bootstrap_token(
    endpoint: &ServerEndpoint,
    bootstrap_token: &str,
) -> Result<AccessToken, ClientError> {
    let answer = http_request(
        endpoint,
        hyper::Method::POST,
        "/oauth/token",
        Some("application/x-www-form-urlencoded"),
        bootstrap_exchange_form(bootstrap_token).into_bytes(),
    )
    .await?;
    if answer.status != 200 {
        return Err(ClientError::Auth {
            status: answer.status,
            body: answer.body,
        });
    }
    decode_access_token(&answer.body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_keeps_only_the_origin_and_derives_the_socket_url() {
        let endpoint = ServerEndpoint::parse("http://127.0.0.1:3773/some/path?x=1#y").unwrap();
        assert_eq!(endpoint.origin(), "http://127.0.0.1:3773/");
        assert_eq!(endpoint.authority(), "127.0.0.1:3773");
        assert_eq!(
            endpoint.ws_url(),
            "ws://127.0.0.1:3773/ws?orchestrationProtocol=2"
        );
        let default_port = ServerEndpoint::parse("http://localhost").unwrap();
        assert_eq!(default_port.authority(), "localhost:80");
    }

    #[test]
    fn endpoint_refuses_origins_it_cannot_reach() {
        for raw in ["https://example.com", "ftp://example.com", "not a url"] {
            assert!(
                matches!(ServerEndpoint::parse(raw), Err(ClientError::InvalidUrl(_))),
                "case {raw}"
            );
        }
    }

    #[test]
    fn the_exchange_form_percent_encodes_every_field() {
        let form = bootstrap_exchange_form("a b+c");
        assert_eq!(
            form,
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange\
             &subject_token=a+b%2Bc\
             &subject_token_type=urn%3At3%3Aparams%3Aoauth%3Atoken-type%3Aenvironment-bootstrap\
             &requested_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token"
        );
    }

    #[test]
    fn the_token_answer_decodes_and_rejects_an_empty_token() {
        let token = decode_access_token(
            r#"{"access_token":"tok","token_type":"Bearer","expires_in":60,"scope":"a b"}"#,
        )
        .unwrap();
        assert_eq!(
            token,
            AccessToken {
                token: "tok".into(),
                expires_in: Some(60),
                scope: "a b".into()
            }
        );
        assert!(decode_access_token(r#"{"access_token":""}"#).is_err());
        assert!(decode_access_token("nope").is_err());
    }
}
