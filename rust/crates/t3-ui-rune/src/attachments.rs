//! The images the composer carries into the next message: pasted (`⌘V`) or picked with the
//! paperclip, checked against the server's limits, shown as thumbnails, and uploaded on send;
//! and the small square thumbnails their inline chips draw.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rune::{ClipboardContent, Image, ImageCache, Pixels, Waker};
use t3_client_runtime::commands::MAX_IMAGE_BYTES;
use t3_client_runtime::context_references::format_attachment_size;

/// The thumbnail's side in points (`ComposerAttachmentMediaRow`'s `h-16 w-16` tile).
pub const THUMBNAIL: f32 = 64.0;
/// The name a pasted image goes by, as a browser names a clipboard image file.
pub const PASTED_NAME: &str = "image.png";

pub use t3_client_runtime::commands::PendingImageAttachment;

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

/// `middleTruncateAttachmentName`: a name longer than `max` characters keeps its start and its
/// last 14 (its extension), joined by an ellipsis.
#[must_use]
pub fn middle_truncate_name(name: &str, max: usize) -> String {
    let characters: Vec<char> = name.chars().collect();
    if characters.len() <= max {
        return name.to_owned();
    }
    match max {
        0 => return String::new(),
        1 => return "…".to_owned(),
        _ => {}
    }
    let available = max - 1;
    let suffix = (available - 1).min(if available >= 18 {
        14
    } else {
        available.div_ceil(2)
    });
    let prefix = available - suffix;
    let mut out: String = characters[..prefix].iter().collect();
    out.push('…');
    out.extend(&characters[characters.len() - suffix..]);
    out
}

/// What an image's chip reads in the draft (`ImageChipButton`): its name, cut in the middle past
/// 36 characters, and its size.
#[must_use]
pub fn chip_label(attachment: &PendingImageAttachment) -> String {
    format!(
        "{} {}",
        middle_truncate_name(&attachment.name, 36),
        format_attachment_size(attachment.bytes.len() as u64)
    )
}

/// A chip thumbnail's side in device pixels: one `text-sm` em (14 points) at
/// [`crate::favicons::DECODE_SCALE`].
const CHIP_PIXELS: usize = 42;
/// `rounded-sm` (2 of the em's 14 points) in device pixels.
const CHIP_RADIUS: f32 = 6.0;

/// The thumbnails inline image chips draw (`size-[1em] rounded-sm object-cover`): each image's
/// centre cropped square and rounded, made once and kept by the image's key.
#[derive(Default)]
pub struct ChipThumbnails(HashMap<String, Pixels>);

impl ChipThumbnails {
    /// Past this many, the next new one starts the cache over.
    const MAX: usize = 256;

    /// `image`'s chip thumbnail, kept as `key`; `None` until it has decoded.
    pub fn get(&mut self, key: &str, image: &Image) -> Option<Pixels> {
        if let Some(pixels) = self.0.get(key) {
            return Some(pixels.clone());
        }
        if !image.is_ready() || image.error().is_some() {
            return None;
        }
        let (width, height, rgba) = image.pixels().to_rgba()?;
        if self.0.len() >= Self::MAX {
            self.0.clear();
        }
        let pixels = cover_square(width as usize, height as usize, &rgba);
        self.0.insert(key.to_owned(), pixels.clone());
        Some(pixels)
    }
}

/// The square at the centre of a `width`×`height` straight-alpha RGBA image, averaged down to
/// [`CHIP_PIXELS`] with [`CHIP_RADIUS`] corners.
// reason: pixel indices and channel averages stay within their integer ranges.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn cover_square(width: usize, height: usize, rgba: &[u8]) -> Pixels {
    let side = width.min(height).max(1);
    let (left, top) = (
        (width - side.min(width)) / 2,
        (height - side.min(height)) / 2,
    );
    let out_side = CHIP_PIXELS.min(side);
    let radius = CHIP_RADIUS * out_side as f32 / CHIP_PIXELS as f32;
    let mut out = vec![0_u8; out_side * out_side * 4];
    for y in 0..out_side {
        let (y0, y1) = (
            y * side / out_side,
            ((y + 1) * side / out_side).max(y * side / out_side + 1),
        );
        for x in 0..out_side {
            let (x0, x1) = (
                x * side / out_side,
                ((x + 1) * side / out_side).max(x * side / out_side + 1),
            );
            let (mut color, mut alpha, mut count) = ([0_u64; 3], 0_u64, 0_u64);
            for sy in (top + y0)..(top + y1).min(height) {
                for sx in (left + x0)..(left + x1).min(width) {
                    let at = (sy * width + sx) * 4;
                    let Some(pixel) = rgba.get(at..at + 4) else {
                        continue;
                    };
                    let a = u64::from(pixel[3]);
                    for (sum, channel) in color.iter_mut().zip(pixel) {
                        *sum += u64::from(*channel) * a;
                    }
                    alpha += a;
                    count += 1;
                }
            }
            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
            let edge = out_side as f32 - radius;
            let (dx, dy) = (cx - cx.clamp(radius, edge), cy - cy.clamp(radius, edge));
            let coverage = (radius - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);
            let at = (y * out_side + x) * 4;
            for (target, sum) in out[at..at + 3].iter_mut().zip(color) {
                *target = sum.checked_div(alpha).unwrap_or(0) as u8;
            }
            let mean = alpha as f32 / count.max(1) as f32;
            out[at + 3] = (mean * coverage).round() as u8;
        }
    }
    Pixels::from_rgba(out_side as u32, out_side as u32, out)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        PendingImageAttachment, chip_label, cover_square, html_is_only_image, middle_truncate_name,
        paste_takes_images,
    };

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

    #[test]
    fn a_chip_reads_its_name_cut_in_the_middle_and_its_size() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(168_000, 0);
        let pasted = PendingImageAttachment::from_bytes("image.png", png).expect("a png");
        assert_eq!(chip_label(&pasted), "image.png 165 KB");
        assert_eq!(
            middle_truncate_name("Screenshot 2026-12-09 at 15.24.31 copy.png", 36),
            "Screenshot 2026-12-09…24.31 copy.png"
        );
        assert_eq!(middle_truncate_name("short.png", 36), "short.png");
    }

    #[test]
    fn a_chip_thumbnail_is_the_centre_square_with_rounded_corners() {
        // A 4x2 image: red on the outer columns, blue in the middle two.
        let mut rgba = Vec::new();
        for _ in 0..2 {
            for column in 0..4 {
                rgba.extend(if column == 0 || column == 3 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                });
            }
        }
        let (width, height, pixels) = cover_square(4, 2, &rgba).to_rgba().expect("pixels");
        assert_eq!((width, height), (2, 2));
        assert!(
            pixels.chunks(4).all(|pixel| pixel[..3] == [0, 0, 255]),
            "the red edges are cropped away: {pixels:?}"
        );
        let mut big = Vec::new();
        for _ in 0..(120 * 90) {
            big.extend([10, 200, 30, 255]);
        }
        let (side, _, pixels) = cover_square(120, 90, &big).to_rgba().expect("pixels");
        assert_eq!(side, 42);
        let alpha = |x: usize, y: usize| pixels[(y * 42 + x) * 4 + 3];
        assert_eq!(alpha(0, 0), 0, "a rounded corner");
        assert_eq!(alpha(21, 21), 255);
        assert_eq!(alpha(21, 0), 255, "an edge's middle stays square");
    }
}
