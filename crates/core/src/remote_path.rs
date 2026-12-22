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
    /// Accepts exactly one trailing slash; "/" is the section root, stored
    /// as the empty string internally.
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if s.is_empty() {
            return Err(Error::InvalidPath("path is empty".into()));
        }
        let s = s.strip_suffix('/').unwrap_or(s);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_escapes_slash_and_backslash() {
        let p = RemotePath::root().join("foo/bar\\baz").unwrap();
        assert_eq!(p.as_str(), "/my-files/foo\\/bar\\\\baz");
        assert_eq!(p.file_name().as_deref(), Some("foo/bar\\baz"));
        assert_eq!(p.parent().unwrap(), RemotePath::root());
    }

    #[test]
    fn strip_prefix_is_segment_aware() {
        let base = RemotePath::parse("/my-files/docs").unwrap();
        let p = RemotePath::parse("/my-files/docs/a\\/b/c.txt").unwrap();
        assert_eq!(p.strip_prefix(&base).unwrap(), vec!["a/b", "c.txt"]);
        // A sibling with a similar name must not match.
        let other = RemotePath::parse("/my-files/docsX/a").unwrap();
        assert!(other.strip_prefix(&base).is_none());
    }

    #[test]
    fn segments_roundtrip() {
        let p = RemotePath::parse("/my-files/x\\/y/z").unwrap();
        assert_eq!(p.segments(), vec!["my-files", "x/y", "z"]);
        let rebuilt = RemotePath::from_segments(p.segments()).unwrap();
        assert_eq!(rebuilt, p);
    }

    #[test]
    fn rejects_bad_paths() {
        assert!(RemotePath::parse("relative").is_err());
        assert!(RemotePath::parse("/a//b").is_err());
        assert!(RemotePath::parse("/a/../b").is_err());
        assert!(RemotePath::root().join("..").is_err());
        assert!(RemotePath::root().join("").is_err());
    }

    #[test]
    fn root_handling() {
        assert!(RemotePath::parse("/").unwrap().as_str().is_empty());
        assert!(RemotePath::root().is_section_root());
        assert!(!RemotePath::parse("/my-files/a").unwrap().is_section_root());
        assert_eq!(RemotePath::root().file_name().as_deref(), Some("my-files"));
        assert_eq!(RemotePath::parse("/").unwrap().file_name(), None);
    }

    #[test]
    fn root_sentinel_joins_and_roundtrips_as_absolute_paths() {
        let root = RemotePath::parse("/").unwrap();
        let joined = root.join("my-files").unwrap();
        assert_eq!(joined.as_str(), "/my-files");
        assert_eq!(joined, RemotePath::root());
        assert_eq!(root.join_uid("u1").unwrap().as_str(), "/u1");

        let sibling = RemotePath::root().parent().unwrap().join("trash").unwrap();
        assert_eq!(sibling.as_str(), "/trash");
        assert_eq!(RemotePath::parse(sibling.as_str()).unwrap(), sibling);

        let empty = RemotePath::from_segments(std::iter::empty()).unwrap();
        assert_eq!(empty, root);
        assert!(empty.segments().is_empty());
        assert_eq!(empty.join("a").unwrap().as_str(), "/a");
    }

    #[test]
    fn display_and_join_uid() {
        let p = RemotePath::parse("/my-files/docs").unwrap();
        assert_eq!(p.to_string(), "/my-files/docs");
        let u = RemotePath::root().join_uid("abc").unwrap();
        assert!(u.as_str().contains("abc"));
    }

    #[test]
    fn trailing_slash_and_whitespace_are_tolerated() {
        assert_eq!(
            RemotePath::parse("/my-files/ ").unwrap().as_str(),
            "/my-files"
        );
        assert_eq!(
            RemotePath::parse("  /my-files  ").unwrap().as_str(),
            "/my-files"
        );
    }
}
