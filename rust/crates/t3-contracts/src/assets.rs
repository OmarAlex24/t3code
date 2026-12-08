//! `packages/contracts/src/assets.ts` resource inputs shared by authorization and asset URLs.

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::base::{NonNegativeInt, TrimmedNonEmptyString, WireString};
use crate::forward_compat::{LiteralTrue, optional_key};
use crate::ids::{ThreadId, TurnItemId};
use crate::js::js_length;

const ASSET_PATH_MAX_LENGTH: usize = 1024;

fn decode_trimmed_max<const MAX: usize>(raw: &str) -> Result<String, String> {
    let decoded =
        <TrimmedNonEmptyString as WireString>::decode(raw).map_err(|error| error.to_string())?;
    let value = decoded.as_str();
    if js_length(value) > MAX {
        return Err(format!("expected at most {MAX} UTF-16 code units"));
    }
    Ok(value.to_owned())
}

macro_rules! trimmed_max_string {
    ($name:ident, $max:expr, $validate:path) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            fn decode_bounded(raw: &str) -> Result<Self, String> {
                let value = decode_trimmed_max::<$max>(raw)?;
                $validate(value).map($name)
            }

            /// The validated string.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer).map_err(D::Error::custom)?;
                Self::decode_bounded(&raw).map_err(D::Error::custom)
            }
        }
    };
}

#[allow(clippy::unnecessary_wraps)]
fn identity(value: String) -> Result<String, String> {
    Ok(value)
}

fn native_app_id(value: String) -> Result<String, String> {
    if value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        Ok(value)
    } else {
        Err("expected a native app id of ASCII letters, digits, '.', '_' or '-'".to_owned())
    }
}

fn project_favicon_path(value: String) -> Result<String, String> {
    let lower = value.to_ascii_lowercase();
    let valid = [
        ".avif", ".gif", ".icns", ".ico", ".jpeg", ".jpg", ".png", ".svg", ".webp",
    ]
    .iter()
    .any(|extension| lower.ends_with(extension));
    if valid {
        Ok(value)
    } else {
        Err("expected a favicon path with an image extension".to_owned())
    }
}

fn uuid(value: String) -> Result<String, String> {
    let parts: Vec<&str> = value.split('-').collect();
    let valid = parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, length)| {
            part.len() == length && part.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    if valid {
        Ok(value)
    } else {
        Err("expected a UUID".to_owned())
    }
}

trimmed_max_string!(AssetPath, ASSET_PATH_MAX_LENGTH, identity);
trimmed_max_string!(AttachmentId, 256, identity);
trimmed_max_string!(AttachmentFileName, 255, identity);
trimmed_max_string!(AttachmentMimeType, 100, identity);
trimmed_max_string!(AssetUrl, 2048, identity);
trimmed_max_string!(AssetRepository, 512, identity);
trimmed_max_string!(NativeAppId, 512, native_app_id);
trimmed_max_string!(NativeAppDisplayName, 160, identity);
trimmed_max_string!(
    ProjectFaviconPath,
    ASSET_PATH_MAX_LENGTH,
    project_favicon_path
);
trimmed_max_string!(McpAppDocumentId, 36, uuid);

/// `EnvironmentThemeId`: lowercase slugs except the stock appearance keywords.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct EnvironmentThemeId(String);

impl EnvironmentThemeId {
    /// The validated theme id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for EnvironmentThemeId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer).map_err(D::Error::custom)?;
        let bytes = value.as_bytes();
        let valid = (1..=49).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit());
        let valid = valid
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
            && !matches!(value.as_str(), "system" | "light" | "dark");
        if valid {
            Ok(Self(value))
        } else {
            Err(D::Error::custom("expected an environment theme id"))
        }
    }
}

/// The only disposition a media file resource accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaFileDisposition {
    /// `attachment`.
    #[serde(rename = "attachment")]
    Attachment,
}

/// An attachment resource's disposition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentDisposition {
    /// Render inline when the type is safe.
    #[serde(rename = "inline")]
    Inline,
    /// Download as opaque bytes.
    #[serde(rename = "attachment")]
    Attachment,
}

/// The only render intent an attachment resource accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentRenderIntent {
    /// `mcp-app`.
    #[serde(rename = "mcp-app")]
    McpApp,
}

/// `NativeAppIconReference`: an app id, a display name, or an app bundle path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "kebab-case")]
pub enum NativeAppIconReference {
    /// A platform-native application identifier.
    #[serde(rename_all = "camelCase")]
    AppId {
        /// The application identifier.
        app_id: NativeAppId,
    },
    /// An application display name.
    #[serde(rename_all = "camelCase")]
    DisplayName {
        /// The display name.
        display_name: NativeAppDisplayName,
    },
    /// A path to the application bundle or executable.
    #[serde(rename_all = "camelCase")]
    AppPath {
        /// The application path.
        path: AssetPath,
    },
}

/// `AssetResource`: every asset resource tag the TypeScript contract accepts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag", rename_all = "kebab-case")]
pub enum AssetResource {
    /// A file in a thread workspace.
    #[serde(rename_all = "camelCase")]
    WorkspaceFile {
        /// The owning thread.
        thread_id: ThreadId,
        /// The workspace-relative path.
        path: AssetPath,
    },
    /// A media file in a thread workspace.
    #[serde(rename_all = "camelCase")]
    MediaFile {
        /// The owning thread.
        thread_id: ThreadId,
        /// The workspace-relative path.
        path: AssetPath,
        /// Whether it is an attachment.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        disposition: Option<MediaFileDisposition>,
        /// Whether only the owning host may serve it.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        host_only: Option<LiteralTrue>,
    },
    /// A file in a draft workspace.
    #[serde(rename_all = "camelCase")]
    DraftWorkspaceFile {
        /// The draft workspace directory.
        cwd: AssetPath,
        /// The workspace-relative path.
        path: AssetPath,
        /// Whether it is an attachment.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        disposition: Option<MediaFileDisposition>,
    },
    /// A stored chat attachment.
    #[serde(rename_all = "camelCase")]
    Attachment {
        /// The attachment id.
        attachment_id: AttachmentId,
        /// The download file name.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        file_name: Option<AttachmentFileName>,
        /// The claimed MIME type.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        mime_type: Option<AttachmentMimeType>,
        /// Inline or download disposition.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        disposition: Option<AttachmentDisposition>,
        /// The caller's render intent.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        render_intent: Option<AttachmentRenderIntent>,
        /// The MCP app document the asset belongs to.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        mcp_app_document_id: Option<McpAppDocumentId>,
    },
    /// An image emitted by a tool output item.
    #[serde(rename_all = "camelCase")]
    ToolOutputImage {
        /// The owning thread.
        thread_id: ThreadId,
        /// The turn item.
        item_id: TurnItemId,
        /// The zero-based image index.
        index: NonNegativeInt,
    },
    /// A project's favicon.
    #[serde(rename_all = "camelCase")]
    ProjectFavicon {
        /// The project directory.
        cwd: AssetPath,
        /// A cache-key hint for the favicon path.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<ProjectFaviconPath>,
    },
    /// A native application's icon.
    #[serde(rename_all = "camelCase")]
    NativeAppIcon {
        /// The application reference.
        app: NativeAppIconReference,
    },
    /// An environment theme's background.
    #[serde(rename_all = "camelCase")]
    EnvironmentThemeBackground {
        /// The published theme id.
        theme_id: EnvironmentThemeId,
    },
    /// Credentialed media on a source-control host.
    #[serde(rename_all = "camelCase")]
    GithubMedia {
        /// The checkout directory.
        cwd: AssetPath,
        /// The media URL.
        url: AssetUrl,
        /// The repository name, when different from the checkout's.
        #[serde(
            default,
            with = "optional_key",
            skip_serializing_if = "Option::is_none"
        )]
        repository: Option<AssetRepository>,
    },
}

impl AssetResource {
    /// Whether a URL for this resource reads a caller-selected file from the filesystem.
    #[must_use]
    pub fn reads_filesystem(&self) -> bool {
        matches!(
            self,
            Self::WorkspaceFile { .. } | Self::MediaFile { .. } | Self::DraftWorkspaceFile { .. }
        ) || matches!(
            self,
            Self::NativeAppIcon {
                app: NativeAppIconReference::AppPath { .. }
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_tags_missing_fields_and_null_optional_keys_are_rejected() {
        for value in [
            json!({ "_tag": "unknown" }),
            json!({ "_tag": "attachment" }),
            json!({ "_tag": "attachment", "attachmentId": "a", "mimeType": null }),
            json!({ "_tag": "workspace-file", "threadId": "t" }),
        ] {
            assert!(
                serde_json::from_value::<AssetResource>(value.clone()).is_err(),
                "case {value}"
            );
        }
    }

    #[test]
    fn every_contract_tag_decodes() {
        let thread = json!({ "threadId": "thread-1" });
        for value in [
            json!({ "_tag": "workspace-file", "threadId": "thread-1", "path": "a.txt" }),
            json!({ "_tag": "media-file", "threadId": "thread-1", "path": "a.txt" }),
            json!({ "_tag": "draft-workspace-file", "cwd": "/repo", "path": "a.txt" }),
            json!({ "_tag": "attachment", "attachmentId": "pending-abc" }),
            json!({ "_tag": "tool-output-image", "threadId": "thread-1", "itemId": "item-1", "index": 0 }),
            json!({ "_tag": "project-favicon", "cwd": "/repo", "path": "icon.png" }),
            json!({ "_tag": "native-app-icon", "app": { "_tag": "app-path", "path": "/Applications/A.app" } }),
            json!({ "_tag": "environment-theme-background", "themeId": "paper" }),
            json!({ "_tag": "github-media", "cwd": "/repo", "url": "https://example.com/a.png" }),
        ] {
            assert!(
                serde_json::from_value::<AssetResource>(value.clone()).is_ok(),
                "case {value} with {thread}"
            );
        }
    }
}
