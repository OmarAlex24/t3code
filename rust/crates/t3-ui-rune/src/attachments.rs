//! The images the composer carries into the next message: pasted (`⌘V`) or picked with the
//! paperclip, checked against the server's limits, shown as thumbnails, and uploaded on send.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rune::{ClipboardContent, Image, ImageCache, Waker};
use t3_client_runtime::commands::{MAX_IMAGE_BYTES, image_mime_type};

/// The thumbnail's side in points (`ComposerAttachmentMediaRow`'s `h-16 w-16` tile).
pub const THUMBNAIL: f32 = 64.0;
/// The name a pasted image goes by, as a browser names a clipboard image file.
pub const PASTED_NAME: &str = "image.png";

/// One image waiting to be sent: what the bridge uploads before the message goes out.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingImageAttachment {
    /// The file name it is sent under.
    pub name: String,
    /// Its `image/*` type, read from its bytes.
    pub mime_type: String,
    /// The file.
    pub bytes: Arc<[u8]>,
}

impl std::fmt::Debug for PendingImageAttachment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingImageAttachment")
            .field("name", &self.name)
            .field("mime_type", &self.mime_type)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

impl PendingImageAttachment {
    /// `bytes` as an attachment named `name`, when they are an image a message may carry
    /// (PNG, JPEG, WebP or GIF, at most `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`); else why not.
    pub fn from_bytes(name: &str, bytes: Vec<u8>) -> Result<Self, String> {
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "{name} is larger than {} MB, the most an image may be.",
                MAX_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        let Some(mime_type) = image_mime_type(&bytes) else {
            return Err(format!(
                "{name} can't be attached: only PNG, JPEG, WebP and GIF images can."
            ));
        };
        Ok(Self {
            name: name.to_owned(),
            mime_type: mime_type.to_owned(),
            bytes: bytes.into(),
        })
    }
}

/// A composer thumbnail: the image and its decoded tile.
pub struct ComposerImage {
    /// Its key among the composer's images, stable while it is attached.
    pub key: u64,
    /// What is sent.
    pub attachment: PendingImageAttachment,
    /// The tile, decoded once when it was attached.
    pub thumbnail: Image,
}

/// Images read off the UI thread, waiting for the next poll.
#[derive(Clone, Default)]
struct Arrivals {
    landed: Arc<Mutex<Vec<Result<PendingImageAttachment, String>>>>,
    picking: Arc<AtomicBool>,
}

/// The composer's images.
pub struct ComposerAttachments {
    /// In the order they were attached.
    pub images: Vec<ComposerImage>,
    next_key: u64,
    decoder: ImageCache,
    arrivals: Arrivals,
    waker: Waker,
}

impl ComposerAttachments {
    /// No images; `waker` redraws the window when a thumbnail decodes or a read lands.
    pub fn new(waker: Waker) -> Self {
        Self {
            images: Vec::new(),
            next_key: 0,
            decoder: ImageCache::new(Arc::clone(&waker)),
            arrivals: Arrivals::default(),
            waker,
        }
    }

    /// Whether the next message carries any image.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// Attaches `attachment`, decoding its thumbnail.
    pub fn add(&mut self, attachment: PendingImageAttachment) {
        let thumbnail = self
            .decoder
            .load_scaled(Arc::clone(&attachment.bytes), THUMBNAIL, 3.0);
        self.next_key += 1;
        self.images.push(ComposerImage {
            key: self.next_key,
            attachment,
            thumbnail,
        });
    }

    /// Drops the image keyed `key`.
    pub fn remove(&mut self, key: u64) {
        self.images.retain(|image| image.key != key);
    }

    /// Every image, for the message being sent; the composer empties.
    pub fn take(&mut self) -> Vec<PendingImageAttachment> {
        std::mem::take(&mut self.images)
            .into_iter()
            .map(|image| image.attachment)
            .collect()
    }

    /// Attaches what a background read brought; answers the reasons any could not be.
    pub fn take_arrivals(&mut self) -> Option<Vec<String>> {
        let landed = std::mem::take(
            &mut *self
                .arrivals
                .landed
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if landed.is_empty() {
            return None;
        }
        let mut refused = Vec::new();
        for arrival in landed {
            match arrival {
                Ok(attachment) => self.add(attachment),
                Err(reason) => refused.push(reason),
            }
        }
        Some(refused)
    }

    /// Takes a paste into the composer when it is images rather than text: answers `None` to
    /// leave it to the text field, else the reasons any image could not be attached.
    pub fn paste(&mut self, content: &ClipboardContent) -> Option<Vec<String>> {
        let files: Vec<&Path> = content.files().iter().map(PathBuf::as_path).collect();
        if !paste_takes_images(
            content.text(),
            content.html(),
            content.image().is_some(),
            &files,
        ) {
            return None;
        }
        if let Some(image) = content.image() {
            return Some(
                match PendingImageAttachment::from_bytes(PASTED_NAME, image.png().to_vec()) {
                    Ok(attachment) => {
                        self.add(attachment);
                        Vec::new()
                    }
                    Err(reason) => vec![reason],
                },
            );
        }
        let paths: Vec<PathBuf> = files.iter().map(|path| path.to_path_buf()).collect();
        self.read_in_background(move || paths.into_iter().map(|path| Ok(Some(path))).collect());
        Some(Vec::new())
    }

    /// Opens the system's file picker for one image, off the UI thread; a second click while it
    /// is open does nothing.
    pub fn pick(&self) {
        if self.arrivals.picking.swap(true, Ordering::AcqRel) {
            return;
        }
        let picking = Arc::clone(&self.arrivals.picking);
        self.read_in_background(move || {
            let picked = pick_image_file();
            picking.store(false, Ordering::Release);
            vec![picked]
        });
    }

    /// Reads the files `find` names on a worker thread; each lands at the next poll.
    fn read_in_background(
        &self,
        find: impl FnOnce() -> Vec<Result<Option<PathBuf>, String>> + Send + 'static,
    ) {
        let arrivals = self.arrivals.clone();
        let waker = Arc::clone(&self.waker);
        let spawned = std::thread::Builder::new()
            .name("t3-attachments".into())
            .spawn(move || {
                let read: Vec<_> = find()
                    .into_iter()
                    .filter_map(|found| match found {
                        Ok(Some(path)) => Some(read_image_file(&path)),
                        Ok(None) => None,
                        Err(reason) => Some(Err(reason)),
                    })
                    .collect();
                if read.is_empty() {
                    return;
                }
                arrivals
                    .landed
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend(read);
                waker();
            });
        if spawned.is_err() {
            self.arrivals.picking.store(false, Ordering::Release);
        }
    }
}

/// Whether a paste is images to attach rather than text to insert, as the web composer decides
/// (`shouldHandleComposerAttachmentPaste`): an image or files with no text; files whose names
/// are the text (a Finder copy); or an image beside HTML that is only that image (Copy Image,
/// which puts the image's URL in the text). Rich text sources (Word, Pages) that add a picture
/// of the text keep pasting text.
fn paste_takes_images(text: &str, html: Option<&str>, image: bool, files: &[&Path]) -> bool {
    if !image && files.is_empty() {
        return false;
    }
    let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    if lines.is_empty() {
        return true;
    }
    let named = |line: &str| {
        files
            .iter()
            .any(|path| path.file_name().is_some_and(|name| name == line))
    };
    if !files.is_empty() && lines.iter().all(|line| named(line)) {
        return true;
    }
    image && html.is_some_and(html_is_only_image)
}

/// Whether `html` shows an image and no text.
fn html_is_only_image(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    if !lower.contains("<img") {
        return false;
    }
    let mut outside = String::new();
    let mut in_tag = false;
    for character in lower.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => outside.push(character),
            _ => {}
        }
    }
    outside.replace("&nbsp;", "").trim().is_empty()
}

/// Reads an image file the user chose, refusing one too large before reading it.
fn read_image_file(path: &Path) -> Result<PendingImageAttachment, String> {
    let name = path.file_name().map_or_else(
        || "image".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let too_large = |name: &str| {
        format!(
            "{name} is larger than {} MB, the most an image may be.",
            MAX_IMAGE_BYTES / (1024 * 1024)
        )
    };
    let size = std::fs::metadata(path)
        .map_err(|error| format!("Could not read {name}: {error}"))?
        .len();
    if usize::try_from(size).map_or(true, |size| size > MAX_IMAGE_BYTES) {
        return Err(too_large(&name));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("Could not read {name}: {error}"))?;
    PendingImageAttachment::from_bytes(&name, bytes)
}

/// The macOS file picker (`choose file`), limited to images: the chosen path, `None` when the
/// user cancels.
#[cfg(target_os = "macos")]
fn pick_image_file() -> Result<Option<PathBuf>, String> {
    let output = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-e",
            r#"POSIX path of (choose file of type {"public.image"} with prompt "Attach an image")"#,
        ])
        .output()
        .map_err(|error| format!("Could not open the file picker: {error}"))?;
    if output.status.success() {
        let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        return Ok((!path.is_empty()).then(|| PathBuf::from(path)));
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    // AppleScript's "User canceled." is error -128.
    if stderr.contains("-128") {
        return Ok(None);
    }
    Err(format!("The file picker failed: {}", stderr.trim()))
}

#[cfg(not(target_os = "macos"))]
fn pick_image_file() -> Result<Option<PathBuf>, String> {
    Err("Picking a file isn't available on this platform yet. Paste the image instead.".into())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{PendingImageAttachment, html_is_only_image, paste_takes_images};

    #[test]
    fn a_paste_is_images_only_when_the_text_is_not_the_message() {
        let shot = [Path::new("/Users/me/Desktop/shot.png")];
        assert!(paste_takes_images("", None, true, &[]), "a screenshot");
        assert!(!paste_takes_images("hello", None, false, &[]), "plain text");
        assert!(
            !paste_takes_images(
                "Quarterly numbers",
                Some("<p>Quarterly numbers</p>"),
                true,
                &[]
            ),
            "Word's picture of its text stays text"
        );
        assert!(
            paste_takes_images("shot.png", None, false, &shot),
            "a Finder copy"
        );
        assert!(
            paste_takes_images(
                "https://t3.codes/og.png",
                Some(r#"<meta charset="utf-8"><img src="https://t3.codes/og.png">"#),
                true,
                &[]
            ),
            "Copy Image"
        );
        assert!(html_is_only_image("<img src=x>&nbsp;"));
        assert!(!html_is_only_image("<b>hi</b>"));
    }

    #[test]
    fn only_supported_images_within_the_limit_attach() {
        let png = b"\x89PNG\r\n\x1a\nrest".to_vec();
        let attached = PendingImageAttachment::from_bytes("a.png", png).expect("a png");
        assert_eq!(attached.mime_type, "image/png");
        let tiff = PendingImageAttachment::from_bytes("a.tiff", b"II*\0".to_vec());
        assert!(
            tiff.expect_err("tiff")
                .contains("only PNG, JPEG, WebP and GIF")
        );
        let mut huge = b"\x89PNG\r\n\x1a\n".to_vec();
        huge.resize(t3_client_runtime::commands::MAX_IMAGE_BYTES + 1, 0);
        let refused = PendingImageAttachment::from_bytes("big.png", huge).expect_err("too big");
        assert!(refused.contains("larger than 10 MB"), "{refused}");
    }
}
