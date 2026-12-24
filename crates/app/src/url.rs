//! Converting `file://` URLs from Qt pickers to local paths.

use std::path::PathBuf;

/// Convert a `file://` URL to a local path. Only URLs with an empty
/// host qualify; `file://host/path` would otherwise decode to a bogus
/// relative path.
pub fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    if !rest.starts_with('/') {
        return None;
    }
    Some(PathBuf::from(percent_decode(rest)))
}

/// Convert a `file://` URL to a local path, or use the raw string when it
/// is not a URL (older UI builds and the setup form pass plain paths).
pub fn to_path_or_raw(url: &str) -> PathBuf {
    file_url_to_path(url).unwrap_or_else(|| PathBuf::from(url))
}

/// Percent-encode `path` for use inside a `file://` URL: every byte
/// outside the unreserved set and `/` becomes %XX, so spaces, `#`, `?`,
/// and non-ASCII never break or truncate the URL.
pub fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
