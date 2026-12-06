//! Splits oversized socket frames into prefixed parts and joins them back.

/// Query parameter old clients omit and old servers ignore.
pub const SOCKET_FRAME_PARTS_QUERY_PARAM: &str = "frameParts";
/// Default part size; at 4,000 bytes/s each part takes about 12 seconds.
pub const SOCKET_FRAME_PART_BYTES: usize = 48 * 1024;
/// Marks every part but the last; no JSON message starts with a record separator.
pub const PART_PREFIX: char = '\u{1e}';
/// Stands in for a held-back part, which the RPC client reads as one liveness frame.
pub const PART_RECEIVED_FRAME: &str = r#"{"_tag":"Pong"}"#;

/// Splits on the UTF-8 size the frame has on the wire, never inside a surrogate pair.
#[must_use]
pub fn split_socket_frame(frame: &str, part_bytes: usize) -> Vec<String> {
    // UTF-8 spends at most 3 bytes on a UTF-16 code unit.
    let frame_length = frame.chars().map(char::len_utf16).sum::<usize>();
    if frame_length.saturating_mul(3) <= part_bytes {
        return vec![frame.to_string()];
    }
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0;
    let mut bytes = PART_PREFIX.len_utf8();
    for (index, ch) in frame.char_indices() {
        let size = char_wire_size(ch);
        if bytes + size > part_bytes {
            parts.push(format!("{PART_PREFIX}{}", &frame[start..index]));
            start = index;
            bytes = PART_PREFIX.len_utf8();
        }
        bytes += size;
    }
    parts.push(frame[start..].to_string());
    parts
}

fn char_wire_size(ch: char) -> usize {
    if ch.len_utf16() == 2 {
        4
    } else if ch < '\u{80}' {
        1
    } else if ch < '\u{800}' {
        2
    } else {
        3
    }
}

/// Server side: joins consecutive parts back into whole frames.
#[derive(Debug, Default)]
pub struct SocketFrameJoiner {
    pending: String,
}

impl SocketFrameJoiner {
    /// Folds one incoming frame into its whole form, or a placeholder while parts are held.
    pub fn push(&mut self, frame: &str) -> String {
        if let Some(rest) = frame.strip_prefix(PART_PREFIX) {
            self.pending.push_str(rest);
            return PART_RECEIVED_FRAME.to_string();
        }
        if self.pending.is_empty() {
            return frame.to_string();
        }
        let mut whole = std::mem::take(&mut self.pending);
        whole.push_str(frame);
        whole
    }
}
