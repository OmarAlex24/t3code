//! Chat attachment uploads and serving: TS `AttachmentUpload`, `attachmentStore` and the
//! attachment part of `AssetAccess`.
//!
//! `attachments.createUploadUrl` signs a short-lived upload URL, `POST /api/attachments/upload/…`
//! stores exactly the bytes it names under `<stateDir>/attachments`, `assets.createUrl` signs a
//! read URL for an `attachment` resource, and `GET /api/assets/…` serves it. The signed URL is the
//! credential, as in TS: only an authenticated session with the method's scope can mint one, and
//! an image tag can't carry a bearer token. Not ported: byte ranges, image dimensions, MCP app
//! documents, document text extraction, and every other `assets.createUrl` resource.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use axum::body::Body;
use axum::extract::{Path as RoutePath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac as _};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use t3_contracts::js::js_trim;
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::handlers::ServerContext;

/// `attachments.createUploadUrl`.
pub const ATTACHMENTS_CREATE_UPLOAD_URL: &str = "attachments.createUploadUrl";
/// `attachments.delete`.
pub const ATTACHMENTS_DELETE: &str = "attachments.delete";
/// `assets.createUrl`.
pub const ASSETS_CREATE_URL: &str = "assets.createUrl";
/// TS `ATTACHMENT_UPLOAD_ROUTE_PREFIX`.
pub const ATTACHMENT_UPLOAD_ROUTE_PREFIX: &str = "/api/attachments/upload";
/// TS `ASSET_ROUTE_PREFIX`.
pub const ASSET_ROUTE_PREFIX: &str = "/api/assets";
/// TS `ATTACHMENT_UPLOAD_URL_TTL_MS`.
pub const ATTACHMENT_UPLOAD_URL_TTL_MS: i64 = 10 * 60_000;
/// TS `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// TS `PROVIDER_SEND_TURN_MAX_FILE_BYTES`.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

const ASSET_TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
const HTML_ATTACHMENT_TOKEN_BUCKET_MS: i64 = 30 * 60 * 1000;
const PENDING_THREAD_SEGMENT: &str = "pending";
const SIGNING_KEY_FILE: &str = "asset-access-signing-key.bin";
const SIGNING_KEY_BYTES: usize = 32;
const SUPPORTED_IMAGE_MIME_TYPES: [&str; 4] =
    ["image/gif", "image/jpeg", "image/png", "image/webp"];
/// TS `ATTACHMENT_FILENAME_EXTENSIONS`, in its lookup order.
const ATTACHMENT_FILENAME_EXTENSIONS: [&str; 13] = [
    ".avif", ".bmp", ".gif", ".heic", ".heif", ".ico", ".jpeg", ".jpg", ".png", ".svg", ".tiff",
    ".webp", ".bin",
];
const SVG_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";
const HTML_CONTENT_SECURITY_POLICY: &str =
    "sandbox allow-scripts allow-forms allow-popups allow-downloads";
const DOWNLOAD_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; sandbox";

/// TS `ATTACHMENT_ID_PATTERN`: `<thread segment>-<uuid>[-<extension>]`, case-insensitive.
static ATTACHMENT_ID: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        "(?i)^([a-z0-9_]+(?:-[a-z0-9_]+)*)-([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:-([a-z0-9]{1,10}))?$",
    )
    .expect("the attachment id pattern compiles")
});
static MIME_TYPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^[\w!#$&^.+-]+/[\w!#$&^.+-]+$").expect("the MIME type pattern compiles")
});
static XML_DOCUMENT_MIME_TYPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)(?:/xml(?:$|-)|\+xml$)").expect("the XML MIME pattern compiles")
});
static VIDEO_MIME_TYPE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^video/[\w!#$&^.+-]+$").expect("the video MIME pattern compiles")
});

/// Registers the attachment and asset RPCs.
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let upload_ctx = Arc::clone(ctx);
    let delete_ctx = Arc::clone(ctx);
    let asset_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            ATTACHMENTS_CREATE_UPLOAD_URL,
            move |_context, input: UploadUrlInput| {
                let ctx = Arc::clone(&upload_ctx);
                async move { blocking(move || create_upload_url(&ctx, &input)).await }
            },
        )
        .typed_unary(ATTACHMENTS_DELETE, move |_context, input: DeleteInput| {
            let ctx = Arc::clone(&delete_ctx);
            async move {
                blocking(move || {
                    delete_pending(&ctx, &input.attachment_id);
                    Ok(Value::Null)
                })
                .await
            }
        })
        .typed_unary(ASSETS_CREATE_URL, move |_context, input: AssetUrlInput| {
            let ctx = Arc::clone(&asset_ctx);
            async move { blocking(move || create_asset_url(&ctx, &input.resource)).await }
        })
}

/// The upload and asset HTTP routes.
pub fn routes(ctx: Arc<ServerContext>) -> axum::Router {
    axum::Router::new()
        .route(
            &format!("{ATTACHMENT_UPLOAD_ROUTE_PREFIX}/{{token}}"),
            axum::routing::post(upload),
        )
        .route(
            &format!("{ASSET_ROUTE_PREFIX}/{{token}}/{{*name}}"),
            axum::routing::get(serve_asset),
        )
        .with_state(ctx)
}

async fn blocking<F>(work: F) -> Result<Value, RpcFailure>
where
    F: FnOnce() -> Result<Value, RpcFailure> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| RpcFailure::Die(json!({ "message": error.to_string() })))?
}

fn attachments_dir(ctx: &ServerContext) -> PathBuf {
    ctx.paths.state_dir.join("attachments")
}

// ── Payloads ─────────────────────────────────────────────────────────

/// TS `AttachmentCreateUploadUrlInput`: an image of a supported type, or any file.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(try_from = "RawUploadUrlInput")]
pub struct UploadUrlInput {
    file: bool,
    name: String,
    mime_type: String,
    size_bytes: u64,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUploadUrlInput {
    #[serde(rename = "type")]
    kind: Option<String>,
    name: String,
    mime_type: String,
    size_bytes: u64,
}

impl TryFrom<RawUploadUrlInput> for UploadUrlInput {
    type Error = String;

    fn try_from(raw: RawUploadUrlInput) -> Result<Self, Self::Error> {
        let file = match raw.kind.as_deref() {
            None | Some("image") => false,
            Some("file") => true,
            Some(other) => return Err(format!("unknown attachment type {other:?}")),
        };
        trimmed_non_empty(&raw.name, 255, "name")?;
        let limit = if file {
            trimmed_non_empty(&raw.mime_type, 100, "mimeType")?;
            MAX_FILE_BYTES
        } else {
            if !SUPPORTED_IMAGE_MIME_TYPES.contains(&raw.mime_type.as_str()) {
                return Err(format!("unsupported image type {:?}", raw.mime_type));
            }
            MAX_IMAGE_BYTES
        };
        if raw.size_bytes == 0 || raw.size_bytes > limit {
            return Err(format!("sizeBytes must be between 1 and {limit}"));
        }
        Ok(Self {
            file,
            name: raw.name,
            mime_type: raw.mime_type,
            size_bytes: raw.size_bytes,
        })
    }
}

/// TS `AttachmentDeleteInput`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteInput {
    attachment_id: String,
}

/// TS `AssetCreateUrlInput`; only the `attachment` resource is served.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct AssetUrlInput {
    resource: Value,
}

fn trimmed_non_empty(value: &str, max_chars: usize, field: &str) -> Result<(), String> {
    if value.is_empty() || js_trim(value) != value || value.chars().count() > max_chars {
        return Err(format!(
            "{field} must be a trimmed, non-empty string of at most {max_chars} characters"
        ));
    }
    Ok(())
}

// ── Signing ──────────────────────────────────────────────────────────

/// The `asset-access-signing-key` TS `ServerSecretStore` keeps, created on first use.
fn signing_key(ctx: &ServerContext) -> std::io::Result<[u8; SIGNING_KEY_BYTES]> {
    let dir = crate::auth::secrets_dir(&ctx.paths.state_dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(SIGNING_KEY_FILE);
    let mut key = [0u8; SIGNING_KEY_BYTES];
    getrandom::fill(&mut key).map_err(|error| std::io::Error::other(error.to_string()))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(&path) {
        Ok(mut file) => {
            file.write_all(&key)?;
            file.sync_all()?;
            Ok(key)
        }
        // Another request created it first; its key is the one every URL is signed with.
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::read(&path)?.try_into().map_err(|bytes: Vec<u8>| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} holds {} bytes, not 32", path.display(), bytes.len()),
                )
            })
        }
        Err(error) => Err(error),
    }
}

fn hmac(key: &[u8], payload: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(payload.as_bytes());
    mac
}

/// `<base64url(JSON claims)>.<base64url(HMAC)>`, TS `PayloadSigner.sign`.
fn sign_claims(ctx: &ServerContext, claims: &Value) -> std::io::Result<String> {
    let key = signing_key(ctx)?;
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signature = URL_SAFE_NO_PAD.encode(hmac(&key, &payload).finalize().into_bytes());
    Ok(format!("{payload}.{signature}"))
}

/// The claims of a well-formed, correctly signed, unexpired token of `kind`; `None` otherwise.
fn verify_token(ctx: &ServerContext, token: &str, kind: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let (payload, signature) = (parts.next()?, parts.next()?);
    if parts.next().is_some() || payload.is_empty() {
        return None;
    }
    let key = signing_key(ctx).ok()?;
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    hmac(&key, payload).verify_slice(&signature).ok()?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
    let valid = claims.get("version") == Some(&json!(1))
        && claims.get("kind").and_then(Value::as_str) == Some(kind)
        && claims
            .get("expiresAt")
            .and_then(Value::as_i64)
            .is_some_and(|expires_at| expires_at > crate::http::now_ms());
    valid.then_some(claims)
}

// ── Attachment ids and paths ─────────────────────────────────────────

/// The thread segment and file extension of a well-formed attachment id. The id is a single
/// path segment: no separator, dot, NUL or `..` survives the pattern.
fn parse_attachment_id(id: &str) -> Option<(String, Option<String>)> {
    let captures = ATTACHMENT_ID.captures(id)?;
    Some((
        captures.get(1)?.as_str().to_ascii_lowercase(),
        captures
            .get(3)
            .map(|extension| extension.as_str().to_ascii_lowercase()),
    ))
}

/// TS `attachmentFileExtension`: a short alphanumeric extension, else `.bin`.
fn attachment_file_extension(file_name: &str) -> String {
    let extension = Path::new(file_name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension {
        Some(extension)
            if extension != "part"
                && (1..=10).contains(&extension.len())
                && extension.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            format!(".{extension}")
        }
        _ => ".bin".to_owned(),
    }
}

/// TS `inferImageExtension` for the four supported image types.
fn image_extension(mime_type: &str) -> &'static str {
    match mime_type {
        "image/gif" => ".gif",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/webp" => ".webp",
        _ => ".bin",
    }
}

fn new_uuid() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// `dir/<relative>`, after checking `relative` is one plain file name. The directory is
/// canonicalized so its own symlinks resolve once, before anything is joined to it.
fn confined(dir: &Path, relative: &str) -> Option<PathBuf> {
    let name = Path::new(relative);
    let mut components = name.components();
    let single = matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none();
    if !single || relative.contains('\0') {
        return None;
    }
    Some(std::fs::canonicalize(dir).ok()?.join(name))
}

/// An existing regular file, never a symlink, for an attachment id: TS
/// `resolveAttachmentPathById` with symlink escapes refused.
fn resolve_attachment(dir: &Path, attachment_id: &str) -> Option<PathBuf> {
    let (_, extension) = parse_attachment_id(attachment_id)?;
    let candidates: Vec<String> = match extension {
        Some(extension) => vec![format!("{attachment_id}.{extension}")],
        None => ATTACHMENT_FILENAME_EXTENSIONS
            .iter()
            .map(|extension| format!("{attachment_id}{extension}"))
            .collect(),
    };
    candidates.iter().find_map(|relative| {
        let path = confined(dir, relative)?;
        std::fs::symlink_metadata(&path)
            .ok()
            .filter(std::fs::Metadata::is_file)
            .map(|_| path)
    })
}

fn delete_pending(ctx: &ServerContext, attachment_id: &str) {
    let Some((segment, _)) = parse_attachment_id(attachment_id) else {
        return;
    };
    if segment != PENDING_THREAD_SEGMENT {
        return;
    }
    if let Some(path) = resolve_attachment(&attachments_dir(ctx), attachment_id) {
        let _ = std::fs::remove_file(&path);
        let mut text = path.into_os_string();
        text.push(".txt");
        let _ = std::fs::remove_file(text);
    }
}

// ── RPCs ─────────────────────────────────────────────────────────────

fn signing_failure(error: &std::io::Error, tag: &str, resource: Option<&Value>) -> RpcFailure {
    let mut wire = json!({ "_tag": tag, "cause": { "message": error.to_string() } });
    if let (Some(resource), Value::Object(object)) = (resource, &mut wire) {
        object.insert("resource".to_owned(), resource.clone());
    }
    RpcFailure::Fail(wire)
}

/// TS `issueAttachmentUploadUrl`.
fn create_upload_url(ctx: &ServerContext, input: &UploadUrlInput) -> Result<Value, RpcFailure> {
    let is_svg = input
        .mime_type
        .split(';')
        .next()
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("image/svg+xml"));
    let name = if input.file && is_svg && !input.name.to_ascii_lowercase().ends_with(".svg") {
        format!("{}.svg", input.name)
    } else {
        input.name.clone()
    };
    let suffix = if input.file {
        format!(
            "-{}",
            attachment_file_extension(&name).trim_start_matches('.')
        )
    } else {
        String::new()
    };
    let uuid = new_uuid()
        .map_err(|error| signing_failure(&error, "AttachmentUploadSigningKeyError", None))?;
    let attachment_id = format!("{PENDING_THREAD_SEGMENT}-{uuid}{suffix}");
    let expires_at = crate::http::now_ms() + ATTACHMENT_UPLOAD_URL_TTL_MS;
    let claims = json!({
        "version": 1,
        "kind": "attachment-upload",
        "type": if input.file { "file" } else { "image" },
        "attachmentId": attachment_id,
        "name": name,
        "mimeType": input.mime_type,
        "sizeBytes": input.size_bytes,
        "expiresAt": expires_at,
    });
    let token = sign_claims(ctx, &claims)
        .map_err(|error| signing_failure(&error, "AttachmentUploadSigningKeyError", None))?;
    Ok(json!({
        "attachmentId": attachment_id,
        "relativeUrl": format!("{ATTACHMENT_UPLOAD_ROUTE_PREFIX}/{token}"),
        "expiresAt": expires_at,
    }))
}

/// TS `issueAssetUrl` for an `attachment` resource.
fn create_asset_url(ctx: &ServerContext, resource: &Value) -> Result<Value, RpcFailure> {
    if resource.get("_tag").and_then(Value::as_str) != Some("attachment") {
        return Err(RpcFailure::Die(json!({
            "message": "assets.createUrl serves only attachment resources on this server yet.",
        })));
    }
    let text = |key: &str| resource.get(key).and_then(Value::as_str);
    let attachment_id = text("attachmentId").unwrap_or("");
    let not_found = || {
        RpcFailure::Fail(json!({ "_tag": "AssetAttachmentNotFoundError", "resource": resource }))
    };
    if trimmed_non_empty(attachment_id, 256, "attachmentId").is_err() {
        return Err(not_found());
    }
    let path = resolve_attachment(&attachments_dir(ctx), attachment_id).ok_or_else(not_found)?;
    let extension = parse_attachment_id(attachment_id).and_then(|(_, extension)| extension);
    let video_mime_type = text("mimeType")
        .and_then(|mime| mime.split(';').next())
        .map_or("", str::trim);
    let is_video = VIDEO_MIME_TYPE.is_match(video_mime_type);
    let inline_preview = (text("disposition") == Some("inline"))
        .then(|| extension.as_deref().and_then(inline_preview_mime_type))
        .flatten();
    let download = extension.is_some() && !is_video && inline_preview.is_none();
    let mime_type = inline_preview.map(str::to_owned).or_else(|| {
        if is_video {
            Some(video_mime_type.to_owned())
        } else if download {
            text("mimeType").map(str::to_owned)
        } else {
            None
        }
    });
    let mut expires_at = crate::http::now_ms() + ASSET_TOKEN_TTL_MS;
    if mime_type.as_deref() == Some("text/html") {
        let bucket = HTML_ATTACHMENT_TOKEN_BUCKET_MS;
        expires_at = (expires_at + bucket - 1) / bucket * bucket;
    }
    let mut claims = json!({
        "version": 1,
        "kind": "attachment",
        "attachmentId": attachment_id,
        "expiresAt": expires_at,
    });
    if let Value::Object(object) = &mut claims {
        if download {
            object.insert("download".to_owned(), Value::Bool(true));
        }
        if let Some(file_name) = text("fileName") {
            object.insert("fileName".to_owned(), Value::from(file_name));
        }
        if let Some(mime_type) = mime_type {
            object.insert("mimeType".to_owned(), Value::from(mime_type));
        }
    }
    let token = sign_claims(ctx, &claims)
        .map_err(|error| signing_failure(&error, "AssetSigningKeyLoadError", Some(resource)))?;
    let file_name = text("fileName").map_or_else(
        || {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        },
        str::to_owned,
    );
    Ok(json!({
        "relativeUrl": format!("{ASSET_ROUTE_PREFIX}/{token}/{}", encode_uri_component(&file_name)),
        "expiresAt": expires_at,
    }))
}

// ── HTTP ─────────────────────────────────────────────────────────────

fn text_response(status: StatusCode, text: &str) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        text.to_owned(),
    )
        .into_response()
}

/// `POST /api/attachments/upload/<token>`: TS `storeAttachmentUpload`. The body is cut off one
/// byte past the size the token names, so a client can't store more than it was granted.
async fn upload(
    State(ctx): State<Arc<ServerContext>>,
    RoutePath(token): RoutePath<String>,
    request: Request,
) -> Response {
    let Some(claims) = verify_token(&ctx, &token, "attachment-upload") else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    let size = claims.get("sizeBytes").and_then(Value::as_u64).unwrap_or(0);
    let attachment_id = claims
        .get("attachmentId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let text = |key: &str| claims.get(key).and_then(Value::as_str).unwrap_or("");
    let extension = if text("type") == "file" {
        attachment_file_extension(text("name"))
    } else {
        image_extension(text("mimeType")).to_owned()
    };
    if let Some(length) = request.headers().get(header::CONTENT_LENGTH)
        && length
            .to_str()
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
            != Some(size)
    {
        return text_response(
            StatusCode::BAD_REQUEST,
            "Content-Length must match the upload size.",
        );
    }
    let dir = attachments_dir(&ctx);
    let relative = format!("{attachment_id}{extension}");
    let paths = (|| {
        parse_attachment_id(&attachment_id)?;
        std::fs::create_dir_all(&dir).ok()?;
        let part_name = format!("{relative}.{}.part", new_uuid().ok()?);
        Some((confined(&dir, &relative)?, confined(&dir, &part_name)?))
    })();
    let Some((final_path, part_path)) = paths else {
        return text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to resolve attachment path.",
        );
    };
    let limit = usize::try_from(size).unwrap_or(usize::MAX);
    let body = http_body_util::Limited::new(request.into_body(), limit);
    let stored = receive(body, &part_path, size).await;
    let result = match stored {
        Ok(()) => {
            let (final_path, part_path) = (final_path.clone(), part_path.clone());
            tokio::task::spawn_blocking(move || publish(&part_path, &final_path))
                .await
                .unwrap_or_else(|_| {
                    Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to persist upload.".into(),
                    ))
                })
        }
        Err(failure) => Err(failure),
    };
    let _ = tokio::fs::remove_file(&part_path).await;
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err((status, detail)) => text_response(status, &detail),
    }
}

type UploadFailure = (StatusCode, std::borrow::Cow<'static, str>);

async fn receive(
    mut body: http_body_util::Limited<Body>,
    part_path: &Path,
    size: u64,
) -> Result<(), UploadFailure> {
    use tokio::io::AsyncWriteExt as _;
    let persist_failure = || {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            std::borrow::Cow::Borrowed("Failed to persist upload."),
        )
    };
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part_path)
        .await
        .map_err(|_| persist_failure())?;
    let mut received: u64 = 0;
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("Body was more than {size} bytes, expected {size}.").into(),
            ));
        };
        if let Ok(chunk) = frame.into_data() {
            received += chunk.len() as u64;
            file.write_all(&chunk)
                .await
                .map_err(|_| persist_failure())?;
        }
    }
    if received != size {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("Body was {received} bytes, expected {size}.").into(),
        ));
    }
    file.sync_all().await.map_err(|_| persist_failure())
}

/// Publishes without replacing: an upload stays immutable, and a retry of the same bytes passes.
fn publish(part_path: &Path, final_path: &Path) -> Result<(), UploadFailure> {
    let conflict = || {
        (
            StatusCode::CONFLICT,
            std::borrow::Cow::Borrowed("Attachment already uploaded."),
        )
    };
    match std::fs::hard_link(part_path, final_path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = std::fs::symlink_metadata(final_path).map_err(|_| conflict())?;
            if !existing.is_file() {
                return Err(conflict());
            }
            match (file_digest(part_path), file_digest(final_path)) {
                (Ok(left), Ok(right)) if left == right => Ok(()),
                _ => Err(conflict()),
            }
        }
        Err(_) => {
            let copied = (|| -> std::io::Result<()> {
                let mut source = std::fs::File::open(part_path)?;
                let mut target = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(final_path)?;
                std::io::copy(&mut source, &mut target)?;
                target.sync_all()
            })();
            copied.map_err(|_| conflict())
        }
    }
}

fn file_digest(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(hasher.finalize().to_vec())
}

/// `GET`/`HEAD /api/assets/<token>/<name>` for attachment claims.
async fn serve_asset(
    State(ctx): State<Arc<ServerContext>>,
    RoutePath((token, _name)): RoutePath<(String, String)>,
) -> Response {
    let Some(claims) = verify_token(&ctx, &token, "attachment") else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    let attachment_id = claims
        .get("attachmentId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let Some(path) = resolve_attachment(&attachments_dir(&ctx), attachment_id) else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    // The path was checked to be a regular file; refusing symlinks here closes the swap window.
    let opened = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NOFOLLOW.bits())
        .open(&path)
        .await;
    let Ok(file) = opened else {
        return text_response(StatusCode::NOT_FOUND, "Not Found");
    };
    let length = file.metadata().await.map(|metadata| metadata.len()).ok();
    let text = |key: &str| claims.get(key).and_then(Value::as_str);
    let mut headers = asset_response_headers(
        &path,
        claims.get("download") == Some(&Value::Bool(true)),
        text("fileName"),
        text("mimeType"),
    );
    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    let stream = futures_util::stream::unfold(file, |mut file| async move {
        use tokio::io::AsyncReadExt as _;
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(read) => {
                buffer.truncate(read);
                Some((Ok::<_, std::io::Error>(bytes::Bytes::from(buffer)), file))
            }
            Err(error) => Some((Err(error), file)),
        }
    });
    (StatusCode::OK, headers, Body::from_stream(stream)).into_response()
}

/// TS `assetResponseHeaders`: never sniffed, downloads sandboxed as opaque bytes, and documents
/// that render (HTML, SVG, XML) sandboxed so they can't script this origin.
#[must_use]
pub fn asset_response_headers(
    path: &Path,
    download: bool,
    file_name: Option<&str>,
    mime_type: Option<&str>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let mut set = |name: header::HeaderName, value: &str| {
        if let Ok(value) = HeaderValue::from_str(value) {
            headers.insert(name, value);
        }
    };
    set(header::CACHE_CONTROL, "private, max-age=3600");
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if download {
        set(
            header::CONTENT_DISPOSITION,
            &download_content_disposition(file_name),
        );
        set(
            header::CONTENT_SECURITY_POLICY,
            DOWNLOAD_CONTENT_SECURITY_POLICY,
        );
        let safe = mime_type.filter(|mime| is_safe_download_mime_type(mime));
        set(
            header::CONTENT_TYPE,
            safe.unwrap_or("application/octet-stream"),
        );
        return headers;
    }
    let mime = inline_asset_mime_type(path, mime_type);
    if mime.starts_with("audio/") || mime.starts_with("video/") {
        set(header::CACHE_CONTROL, "private, no-store");
    }
    if mime == "text/html" {
        set(header::CONTENT_TYPE, "text/html; charset=utf-8");
        set(
            header::CONTENT_SECURITY_POLICY,
            HTML_CONTENT_SECURITY_POLICY,
        );
        return headers;
    }
    set(header::CONTENT_TYPE, &mime);
    if XML_DOCUMENT_MIME_TYPE.is_match(&mime) {
        set(header::CONTENT_SECURITY_POLICY, SVG_CONTENT_SECURITY_POLICY);
    }
    headers
}

fn is_safe_download_mime_type(mime_type: &str) -> bool {
    let trimmed = mime_type.trim();
    MIME_TYPE.is_match(mime_type)
        && !trimmed.eq_ignore_ascii_case("text/html")
        && !XML_DOCUMENT_MIME_TYPE.is_match(trimmed)
}

/// TS `inlineAssetMimeType`: the claimed type when it is well formed, else the extension's.
fn inline_asset_mime_type(path: &Path, claimed: Option<&str>) -> String {
    if let Some(claimed) = claimed
        .and_then(|claimed| claimed.split(';').next())
        .map(|claimed| claimed.trim().to_ascii_lowercase())
        && MIME_TYPE.is_match(&claimed)
    {
        return claimed;
    }
    path.extension()
        .and_then(|extension| extension.to_str())
        .and_then(|extension| extension_mime_type(&extension.to_ascii_lowercase()))
        .unwrap_or("application/octet-stream")
        .to_owned()
}

/// TS `inlinePreviewMimeTypeForExtension`: server-assigned extensions only.
fn inline_preview_mime_type(extension: &str) -> Option<&'static str> {
    match extension {
        "svg" => Some("image/svg+xml"),
        "pdf" => Some("application/pdf"),
        "html" | "htm" => Some("text/html"),
        other => media_mime_type(other),
    }
}

fn media_mime_type(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "oga" | "ogg" | "opus" => "audio/ogg",
        _ => return None,
    })
}

fn extension_mime_type(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/vnd.microsoft.icon",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "tiff" => "image/tiff",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html",
        "txt" => "text/plain",
        "json" => "application/json",
        other => return media_mime_type(other),
    })
}

/// TS `downloadContentDisposition`.
fn download_content_disposition(file_name: Option<&str>) -> String {
    let Some(file_name) = file_name else {
        return "attachment".to_owned();
    };
    let sanitized: String = file_name
        .chars()
        .map(|c| {
            if c.is_control() || c == '"' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    let ascii: String = sanitized
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { '_' })
        .collect();
    if ascii == sanitized {
        return format!("attachment; filename=\"{ascii}\"");
    }
    let extended = encode_uri_component(&sanitized)
        .replace('\'', "%27")
        .replace('(', "%28")
        .replace(')', "%29")
        .replace('*', "%2A");
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{extended}")
}

/// JS `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_ids_are_single_safe_segments() {
        let uuid = "0f8fad5b-d9cb-469f-a165-70867728950e";
        assert_eq!(
            parse_attachment_id(&format!("pending-{uuid}-pdf")),
            Some(("pending".to_owned(), Some("pdf".to_owned())))
        );
        for bad in [
            "../etc/passwd".to_owned(),
            format!("../pending-{uuid}"),
            format!("pending-{uuid}/x"),
            format!("pending-{uuid}.png"),
            format!("pending-{uuid}\0"),
            "pending".to_owned(),
        ] {
            assert_eq!(parse_attachment_id(&bad), None, "case {bad:?}");
        }
    }

    #[test]
    fn confined_paths_refuse_anything_but_one_file_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(confined(dir.path(), "a.png").is_some());
        for bad in ["../a", "a/b", "/etc/passwd", "..", "."] {
            assert!(confined(dir.path(), bad).is_none(), "case {bad}");
        }
    }

    #[test]
    fn download_dispositions_escape_quotes_and_encode_unicode() {
        assert_eq!(download_content_disposition(None), "attachment");
        assert_eq!(
            download_content_disposition(Some("a\"b.txt")),
            "attachment; filename=\"a_b.txt\""
        );
        assert_eq!(
            download_content_disposition(Some("résumé.pdf")),
            "attachment; filename=\"r_sum_.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf"
        );
    }

    #[test]
    fn html_and_xml_downloads_are_served_as_opaque_bytes() {
        for mime in ["text/html", "image/svg+xml", "application/xml"] {
            let headers = asset_response_headers(Path::new("x.bin"), true, None, Some(mime));
            assert_eq!(
                headers[header::CONTENT_TYPE],
                "application/octet-stream",
                "case {mime}"
            );
        }
    }
}
