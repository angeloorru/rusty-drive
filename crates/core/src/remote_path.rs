//! POSIX remote paths as used by the CLI (`/my-files/...`).
//!
//! Rules (probed, see `docs/cli-surface.md`):
//! - Paths are always POSIX regardless of host OS.
//! - Node names are used when available; undecryptable/conflicting names are
//!   addressed by node UID instead.
//! - `/` inside a name is escaped with a backslash (we also escape `\`).

use crate::errors::{Error, Result};

/// A validated remote path. Invariant: absolute, no trailing `/`,
/// segments are escaped (`\/`), non-empty.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RemotePath(String);

impl RemotePath {
    /// The user's own root folder.
    pub const ROOT: &'static str = "/my-files";

    pub fn root() -> Self {
        Self(Self::ROOT.to_owned())
    }

    /// Parse and normalize a raw path (user input or CLI output).
    /// Accepts exactly one trailing unescaped slash; "/" is the section
    /// root, stored as the empty string internally.
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if s.is_empty() {
            return Err(Error::InvalidPath("path is empty".into()));
        }
        // Strip a trailing slash only when it is a path delimiter, not an
        // escaped `\/` that is part of the final node name.
        let s = match s.strip_suffix('/') {
            Some(stripped) if !slash_is_escaped(s.as_bytes(), s.len() - 1) => stripped,
            _ => s,
        };
        if s.is_empty() {
            // Original input was "/": the top-level sections root.
            return Ok(Self(String::new()));
        }
        if !s.starts_with('/') {
            return Err(Error::InvalidPath(format!("path must be absolute: {s:?}")));
        }
        for seg in split_escaped(&s[1..]) {
            if seg.is_empty() {
                return Err(Error::InvalidPath(format!(
                    "path contains an empty segment: {s:?}"
                )));
            }
            if seg == "." || seg == ".." {
                return Err(Error::InvalidPath(format!(
                    "path contains a dot segment: {s:?}"
                )));
            }
        }
        Ok(Self(s.to_owned()))
    }

    /// Build a path from unescaped segments (escapes applied here).
    pub fn from_segments<I>(segments: I) -> Result<Self>
    where
        I: IntoIterator<Item = String>,
    {
        let mut out = String::new();
        for seg in segments {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err(Error::InvalidPath(format!("bad segment: {seg:?}")));
            }
            out.push('/');
            out.push_str(&escape_segment(&seg));
        }
        Ok(Self(out))
    }

    /// Child by name (escapes `/` in the name).
    pub fn join(&self, name: &str) -> Result<Self> {
        if name.is_empty() || name == "." || name == ".." {
            return Err(Error::InvalidPath(format!("bad name: {name:?}")));
        }
        let mut s = self.0.clone();
        s.push('/');
        s.push_str(&escape_segment(name));
        Ok(Self(s))
    }

    /// Child addressed by UID (UIDs are never escaped).
    pub fn join_uid(&self, uid: &str) -> Result<Self> {
        if uid.is_empty() || uid.contains(['/', '\\']) {
            return Err(Error::InvalidPath(format!("bad uid: {uid:?}")));
        }
        let mut s = self.0.clone();
        s.push('/');
        s.push_str(uid);
        Ok(Self(s))
    }

    /// Raw path as passed to the CLI.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `/` (top-level sections) or a section root such as `/my-files`.
    pub fn is_section_root(&self) -> bool {
        !self.0.contains('/') || self.0 == Self::ROOT
    }

    pub fn parent(&self) -> Option<Self> {
        let s = self.0.as_str();
        let idx = last_unescaped_slash(s)?;
        Some(Self(s[..idx].to_owned()))
    }

    /// Unescaped name of the last segment; `None` for `/`.
    pub fn file_name(&self) -> Option<String> {
        let s = self.0.as_str();
        let idx = last_unescaped_slash(s)?;
        let seg = &s[idx + 1..];
        if seg.is_empty() {
            None
        } else {
            Some(unescape_segment(seg))
        }
    }

    /// Unescaped segments relative to this path.
    pub fn segments(&self) -> Vec<String> {
        let s = self.0.as_str();
        if s.is_empty() {
            return Vec::new();
        }
        split_escaped(&s[1..])
            .iter()
            .map(|seg| unescape_segment(seg))
            .collect()
    }

    /// Segments of `self` below `base`; `None` if not under `base`.
    pub fn strip_prefix(&self, base: &Self) -> Option<Vec<String>> {
        let self_segs = self.segments();
        let base_segs = base.segments();
        if self_segs.len() < base_segs.len()
            || !self_segs.iter().zip(&base_segs).all(|(a, b)| a == b)
        {
            return None;
        }
        Some(self_segs[base_segs.len()..].to_vec())
    }

    pub fn is_under(&self, base: &Self) -> bool {
        self.strip_prefix(base).is_some_and(|rel| !rel.is_empty())
    }
}

impl std::fmt::Display for RemotePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// True when the `/` at byte index `idx` is preceded by an odd number of
/// backslashes, so it is escaped and not a delimiter.
fn slash_is_escaped(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut i = idx;
    while i > 0 && bytes[i - 1] == b'\\' {
        backslashes += 1;
        i -= 1;
    }
    backslashes % 2 == 1
}

/// Escape `/` and `\` in a single node name.
fn escape_segment(name: &str) -> String {
    name.replace('\\', "\\\\").replace('/', "\\/")
}

/// Index of the last `/` that is not escaped. A backslash escapes the
/// character after it, so each `\` skips the following character.
fn last_unescaped_slash(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut last = None;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2, // skip the escaped character
            b'/' => {
                last = Some(i);
                i += 1;
            }
            _ => i += 1,
        }
    }
    last
}

/// Split on `/` delimiters that are not escaped.
fn split_escaped(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let mut backslashes = 0usize;
        while i < bytes.len() && bytes[i] == b'\\' {
            backslashes += 1;
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'/' && backslashes % 2 == 0 {
            parts.push(&s[start..i]);
            i += 1;
            start = i;
        } else if i < bytes.len() {
            i += 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Reverse of [`escape_segment`]: `\\` -> `\`, `\/` -> `/`.
fn unescape_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(c);
        }
    }
    out
}
