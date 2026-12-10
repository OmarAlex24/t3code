//! Project favicons as the web's `ProjectFavicon` draws them: the server signs a URL for a
//! project's icon (`assets.createUrl` with a `project-favicon` resource), its bytes decode
//! through Rune's [`ImageCache`] into a 16-point tile with 25% corners, and a project without
//! one, or whose icon could not be read, keeps its monogram. The images messages carry load the
//! same way, signed as `attachment` resources ([`attachment_source`]).

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs as _};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use rune::{El, Image, ImageCache, SurfaceFit, Waker, el};
use serde_json::json;
use t3_client_runtime::T3Client;
use t3_client_runtime::view_model::ProjectBadge;

use crate::icons;
use crate::theme::Palette;
use crate::view::{glyph, monogram_at};

/// Web `PROJECT_FAVICON_MAX_SOURCE_BYTES`: a larger icon is never read.
pub const MAX_FAVICON_BYTES: usize = 4 * 1024 * 1024;
/// Web `PROJECT_FAVICON_CACHE_MAX_ENTRIES`: projects past this keep their monogram.
pub const MAX_ENTRIES: usize = 128;
/// How long one icon's URL and bytes may take before its project keeps the monogram.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(3);
/// How long one message image may take: up to 10 MB over a remote link.
pub const ATTACHMENT_TIMEOUT: Duration = Duration::from_secs(20);
/// The side message images decode for, in points.
pub const ATTACHMENT_SIDE: f32 = 240.0;
/// TS `PROJECT_FAVICON_FALLBACK_MARKER`: the URL a project without an icon is signed.
const MISSING_MARKER: &str = "project-favicon-missing";
/// Room for an answer's status line, headers and chunk framing past its body.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// The tile's side in points.
pub const TILE: f32 = 16.0;
/// The device scale icons decode for: 1x to 3x displays stay crisp off its mips.
pub const DECODE_SCALE: f32 = 3.0;
/// The tile's side at [`DECODE_SCALE`], in device pixels.
const TILE_PIXELS: usize = 48;

/// Reads one workspace root's icon bytes: `None` when the project has none or they could not be
/// read. Called on the cache's worker thread, so it may block.
pub type Source = dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync;

enum Slot {
    Loading,
    Loaded(Image),
    Missing,
}

#[derive(Default)]
struct Slots {
    by_root: HashMap<String, Slot>,
    /// Bumped by [`FaviconCache::clear`], so an answer for the old server never lands.
    generation: u64,
}

/// The images the window has asked for (project icons by workspace root, message images by
/// attachment id), each read once on one worker thread. A missing or unreadable one is
/// remembered, so it is never asked for again until [`FaviconCache::clear`].
pub struct FaviconCache {
    slots: Arc<Mutex<Slots>>,
    queue: mpsc::Sender<(u64, String)>,
}

impl FaviconCache {
    /// A cache reading icons through `source` on its own worker, which exits with the cache.
    /// `waker` redraws the window when an icon lands and again when it has decoded.
    pub fn new(source: Arc<Source>, waker: Waker) -> Self {
        Self::sized(source, waker, TILE, MAX_FAVICON_BYTES)
    }

    /// [`FaviconCache::new`] for images drawn `side` points across, at most `max_bytes` each.
    pub fn sized(source: Arc<Source>, waker: Waker, side: f32, max_bytes: usize) -> Self {
        let slots = Arc::new(Mutex::new(Slots::default()));
        let (queue, requests) = mpsc::channel::<(u64, String)>();
        let worker_slots = Arc::clone(&slots);
        let images = ImageCache::new(Arc::clone(&waker));
        // A worker that never started drops `requests`, so every root is marked missing.
        let _worker = std::thread::Builder::new()
            .name("t3-favicons".into())
            .spawn(move || {
                for (generation, root) in requests {
                    let slot = source(&root)
                        .filter(|bytes| !bytes.is_empty() && bytes.len() <= max_bytes)
                        .map_or(Slot::Missing, |bytes| {
                            let bytes = match ico_png(&bytes) {
                                Some(png) => png.to_vec(),
                                None => bytes,
                            };
                            Slot::Loaded(images.load_scaled(bytes, side, DECODE_SCALE))
                        });
                    let mut slots = lock(&worker_slots);
                    if slots.generation == generation {
                        slots.by_root.insert(root, slot);
                    }
                    drop(slots);
                    waker();
                }
            });
        Self { slots, queue }
    }

    /// `workspace_root`'s decoded icon, asking for it the first time; `None` while it loads or
    /// decodes, and for a project without a readable one.
    pub fn image(&self, workspace_root: &str) -> Option<Image> {
        let mut slots = lock(&self.slots);
        match slots.by_root.get(workspace_root) {
            Some(Slot::Loaded(image)) => {
                return (image.is_ready() && image.error().is_none()).then(|| image.clone());
            }
            Some(Slot::Loading | Slot::Missing) => return None,
            None if slots.by_root.len() >= MAX_ENTRIES => return None,
            None => {}
        }
        let asked = self
            .queue
            .send((slots.generation, workspace_root.to_owned()))
            .is_ok();
        slots.by_root.insert(
            workspace_root.to_owned(),
            if asked { Slot::Loading } else { Slot::Missing },
        );
        None
    }

    /// Forgets every icon, missing ones included, so the next ask reads each again: for a switch
    /// to another server, whose projects and icons differ.
    pub fn clear(&self) {
        let mut slots = lock(&self.slots);
        slots.by_root.clear();
        slots.generation += 1;
    }
}

fn lock(slots: &Mutex<Slots>) -> MutexGuard<'_, Slots> {
    slots.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The PNG an ICO carries at the smallest size covering the decoded tile (else its largest).
/// Rune's ICO decoder refuses PNG entries that are not 8-bit RGBA, as the `pingdotgg/t3code`
/// repository's `favicon.ico` has; its PNG decoder reads them.
fn ico_png(ico: &[u8]) -> Option<&[u8]> {
    const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    let le = |at: usize, width: usize| {
        let field = ico.get(at..at + width)?;
        Some(
            field
                .iter()
                .rev()
                .fold(0, |value, &byte| value << 8 | usize::from(byte)),
        )
    };
    if le(0, 2)? != 0 || le(2, 2)? != 1 {
        return None;
    }
    (0..le(4, 2)?)
        .filter_map(|index| {
            let entry = 6 + 16 * index;
            let side = match le(entry, 1)? {
                0 => 256,
                side => side,
            };
            let start = le(entry + 12, 4)?;
            let png = ico.get(start..start.checked_add(le(entry + 8, 4)?)?)?;
            png.starts_with(PNG_SIGNATURE).then_some((side, png))
        })
        .min_by_key(|&(side, _)| (side < TILE_PIXELS, side.abs_diff(TILE_PIXELS)))
        .map(|(_, png)| png)
}

/// The icons `client`'s server serves: `assets.createUrl` signs the project's icon URL (or the
/// missing marker), then one plain `GET` reads its bytes, both within [`FETCH_TIMEOUT`].
/// `runtime` is the one `client` runs on; the source blocks on it from the cache's worker.
pub fn server_source(client: T3Client, runtime: tokio::runtime::Handle) -> Arc<Source> {
    Arc::new(move |workspace_root: &str| {
        let resource = json!({ "_tag": "project-favicon", "cwd": workspace_root });
        signed_get(
            &client,
            &runtime,
            resource,
            FETCH_TIMEOUT,
            MAX_FAVICON_BYTES,
        )
    })
}

/// The images messages carry on `client`'s server, by attachment id: `assets.createUrl` signs
/// an inline `attachment` resource, then one `GET` reads it within [`ATTACHMENT_TIMEOUT`].
pub fn attachment_source(client: T3Client, runtime: tokio::runtime::Handle) -> Arc<Source> {
    Arc::new(move |attachment_id: &str| {
        let resource =
            json!({ "_tag": "attachment", "attachmentId": attachment_id, "disposition": "inline" });
        signed_get(
            &client,
            &runtime,
            resource,
            ATTACHMENT_TIMEOUT,
            t3_client_runtime::commands::MAX_IMAGE_BYTES,
        )
    })
}

/// Signs `resource` and reads its bytes, at most `limit` of them, all within `timeout`.
fn signed_get(
    client: &T3Client,
    runtime: &tokio::runtime::Handle,
    resource: serde_json::Value,
    timeout: Duration,
    limit: usize,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let path = runtime.block_on(async {
        tokio::time::timeout(timeout, signed_path(client, resource))
            .await
            .ok()
            .flatten()
    })?;
    http_get(&client.endpoint().authority(), &path, deadline, limit)
}

/// The signed asset path of `resource`; `None` when it has none (a project without an icon).
async fn signed_path(client: &T3Client, resource: serde_json::Value) -> Option<String> {
    let signed = client
        .connection()
        .call("assets.createUrl", json!({ "resource": resource }))
        .await
        .ok()?;
    let path = signed.get("relativeUrl")?.as_str()?;
    // It goes into the request line as is.
    let request_target = path.starts_with('/')
        && !path
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control());
    (request_target && !path.ends_with(MISSING_MARKER)).then(|| path.to_owned())
}

/// One `GET` of `path` over a fresh connection to `authority`, answered before `deadline`, whose
/// body is at most `limit` bytes.
fn http_get(authority: &str, path: &str, deadline: Instant, limit: usize) -> Option<Vec<u8>> {
    let address = authority.to_socket_addrs().ok()?.next()?;
    let mut stream = TcpStream::connect_timeout(&address, time_left(deadline)?).ok()?;
    stream.set_write_timeout(Some(time_left(deadline)?)).ok()?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nAccept: image/*\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut answer = Vec::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        stream.set_read_timeout(Some(time_left(deadline)?)).ok()?;
        let read = stream.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        answer.extend_from_slice(&buffer[..read]);
        if answer.len() > limit + MAX_HEAD_BYTES {
            return None;
        }
    }
    favicon_body(&answer, limit)
}

fn time_left(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

/// The body of a whole HTTP/1.1 answer when it is a `200` whose body is at most `limit` bytes,
/// a chunked one joined.
fn favicon_body(answer: &[u8], limit: usize) -> Option<Vec<u8>> {
    let head_end = answer.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&answer[..head_end]).ok()?;
    let body = &answer[head_end + 4..];
    let mut lines = head.split("\r\n");
    if lines.next()?.split(' ').nth(1)? != "200" {
        return None;
    }
    let (mut chunked, mut length) = (false, None);
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.trim().eq_ignore_ascii_case("chunked");
        } else if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().ok()?);
        }
    }
    let bytes = match (chunked, length) {
        (true, _) => dechunk(body, limit)?,
        (false, Some(length)) => body.get(..length)?.to_vec(),
        (false, None) => body.to_vec(),
    };
    (!bytes.is_empty() && bytes.len() <= limit).then_some(bytes)
}

/// A `Transfer-Encoding: chunked` body's data, joined.
fn dechunk(mut body: &[u8], limit: usize) -> Option<Vec<u8>> {
    let mut joined = Vec::new();
    loop {
        let line_end = body.windows(2).position(|window| window == b"\r\n")?;
        let size = std::str::from_utf8(&body[..line_end]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Some(joined);
        }
        joined.extend_from_slice(body.get(..size)?);
        if joined.len() > limit {
            return None;
        }
        body = body.get(size + 2..)?;
    }
}

/// A project's icon (`ProjectFavicon`): its own favicon in a `size`-point tile with 25% corners,
/// contained like the web's `object-contain`, once decoded; its monogram until then and when it
/// has none.
pub fn project_icon(
    cache: &FaviconCache,
    workspace_root: &str,
    badge: &ProjectBadge,
    size: f32,
    palette: &Palette,
) -> El {
    match cache.image(workspace_root) {
        Some(image) => el()
            .size(size, size)
            .radius(size / 4.0)
            .pixels_fit(image.pixels(), SurfaceFit::Fit),
        None => monogram_at(badge, size, palette),
    }
}

/// The mark of a draft with no project: Lucide `square-dashed` in the muted icon ink, on the same
/// 16-point grid as a project's icon.
pub fn no_project_icon(size: f32, palette: &Palette) -> El {
    glyph(&icons::SQUARE_DASHED, size, palette.icon_muted)
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use super::{
        FaviconCache, MAX_FAVICON_BYTES as MAX, Slot, Source, favicon_body, http_get, lock,
    };

    /// The favicons the `pingdotgg/t3code` repository ships, which Nightly shows for that
    /// project: the 32-point PNG and the `favicon.ico` whose entries are 16-bit PNGs.
    const T3_FAVICON: &[u8] = include_bytes!("../../../../apps/web/public/favicon-32x32.png");
    const T3_FAVICON_ICO: &[u8] = include_bytes!("../../../../apps/web/public/favicon.ico");
    const WAIT: Duration = Duration::from_secs(10);

    /// A cache over `source`, and the channel its waker signals.
    fn cache(source: Arc<Source>) -> (FaviconCache, mpsc::Receiver<()>) {
        let (landed, landings) = mpsc::channel();
        let waker = Arc::new(move || {
            let _ = landed.send(());
        });
        (FaviconCache::new(source, waker), landings)
    }

    #[test]
    fn real_favicons_decode_into_drawable_rune_images() {
        for (icon, side) in [(T3_FAVICON, 32), (T3_FAVICON_ICO, 48)] {
            let (cache, landings) = cache(Arc::new(move |_: &str| Some(icon.to_vec())));
            assert!(
                cache.image("/repo").is_none(),
                "the monogram while it loads"
            );
            landings.recv_timeout(WAIT).expect("the icon lands");
            let loaded = match lock(&cache.slots).by_root.get("/repo") {
                Some(Slot::Loaded(image)) => image.clone(),
                _ => panic!("the bytes became an image"),
            };
            assert_eq!(loaded.wait(), Ok([side, side]), "decoded for the tile");
            let (_, _, rgba) = loaded.pixels().to_rgba().expect("pixels");
            assert!(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|px| px[3] == 255)
                    .count()
                    > 200,
                "the T3 mark is opaque ink"
            );
            let shown = cache.image("/repo").expect("drawn once decoded");
            assert_eq!(shown.id(), loaded.id());
        }
    }

    #[test]
    fn a_missing_icon_is_asked_for_once_until_the_cache_clears() {
        let asks = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&asks);
        let (cache, landings) = cache(Arc::new(move |_: &str| {
            counted.fetch_add(1, Ordering::SeqCst);
            None
        }));
        assert!(cache.image("/plain").is_none());
        assert!(
            cache.image("/plain").is_none(),
            "deduplicated while loading"
        );
        landings.recv_timeout(WAIT).expect("the answer lands");
        for _ in 0..3 {
            assert!(cache.image("/plain").is_none(), "the monogram stays");
        }
        assert_eq!(asks.load(Ordering::SeqCst), 1, "never asked again");

        cache.clear();
        assert!(cache.image("/plain").is_none());
        landings
            .recv_timeout(WAIT)
            .expect("asked again after a clear");
        assert_eq!(asks.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_signed_asset_is_read_off_a_real_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let authority = listener.local_addr().expect("address").to_string();
        let server = std::thread::spawn(move || {
            for answer in [
                chunked_png(),
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
            ] {
                let (mut socket, _) = listener.accept().expect("a client");
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    socket.read_exact(&mut byte).expect("the request");
                    request.push(byte[0]);
                }
                assert!(request.starts_with(b"GET /api/assets/t/favicon.png HTTP/1.1\r\n"));
                socket.write_all(&answer).expect("answered");
            }
        });
        let deadline = || Instant::now() + super::FETCH_TIMEOUT;
        assert_eq!(
            http_get(&authority, "/api/assets/t/favicon.png", deadline(), MAX).as_deref(),
            Some(T3_FAVICON),
            "a chunked 200 joins into the file"
        );
        assert_eq!(
            http_get(&authority, "/api/assets/t/favicon.png", deadline(), MAX),
            None,
            "a 404 is no icon"
        );
        server.join().expect("served");
    }

    fn chunked_png() -> Vec<u8> {
        let mut answer =
            b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nTransfer-Encoding: chunked\r\n\r\n"
                .to_vec();
        for chunk in T3_FAVICON.chunks(1000) {
            answer.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            answer.extend_from_slice(chunk);
            answer.extend_from_slice(b"\r\n");
        }
        answer.extend_from_slice(b"0\r\n\r\n");
        answer
    }

    #[test]
    fn only_a_whole_bounded_ok_body_is_an_icon() {
        let sized = b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\nabcdef";
        assert_eq!(favicon_body(sized, MAX).as_deref(), Some(&b"abc"[..]));
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc";
        assert_eq!(favicon_body(short, MAX), None, "a cut-off body");
        let empty = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(favicon_body(empty, MAX), None);
        let mut huge = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
        huge.resize(huge.len() + super::MAX_FAVICON_BYTES + 1, 0);
        assert_eq!(favicon_body(&huge, MAX), None, "past the cap");
    }
}
