//! Decoding the bundled Windows .ico tray icons for StatusNotifierItem.
//!
//! SNI hosts want ARGB32 pixmaps (straight alpha, network byte order).
//! The bundled .ico files contain only uncompressed 32 bpp DIB entries,
//! so a tiny parser here is enough: no image crate is needed.

use std::collections::BTreeMap;

use crate::uistate::TrayStatus;

/// One decoded icon frame: ARGB32, straight alpha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, [A, R, G, B] per pixel.
    pub data: Vec<u8>,
}

/// Decoder errors.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Buffer too short for the header, directory, or pixel data.
    Truncated,
    /// An entry in a format this decoder does not support (PNG-compressed
    /// or not an uncompressed 32 bpp DIB).
    Unsupported,
}

/// Decode every entry of an ICO container into ARGB32 frames, sorted by
/// ascending width. The bundled icons are all uncompressed 32 bpp DIBs;
/// any other entry format fails the whole file (never half-decode).
pub fn decode_ico(bytes: &[u8]) -> Result<Vec<Decoded>, Error> {
    if bytes.len() < 6 {
        return Err(Error::Truncated);
    }
    let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
    let kind = u16::from_le_bytes([bytes[2], bytes[3]]);
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if reserved != 0 || kind != 1 || count == 0 {
        return Err(Error::Unsupported);
    }
    let dir_end = 6 + 16 * count;
    if bytes.len() < dir_end {
        return Err(Error::Truncated);
    }

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = 6 + i * 16;
        // Directory entry: width byte, height byte (0 means 256),
        // reserved, planes, bpp, byte size, file offset.
        let width = if bytes[e] == 0 { 256 } else { bytes[e] as u32 };
        let height = if bytes[e + 1] == 0 {
            256
        } else {
            bytes[e + 1] as u32
        };
        let size =
            u32::from_le_bytes([bytes[e + 8], bytes[e + 9], bytes[e + 10], bytes[e + 11]]) as usize;
        let offset =
            u32::from_le_bytes([bytes[e + 12], bytes[e + 13], bytes[e + 14], bytes[e + 15]])
                as usize;
        let end = offset.checked_add(size).ok_or(Error::Truncated)?;
        let entry = bytes.get(offset..end).ok_or(Error::Truncated)?;

        // PNG-compressed entries start with the PNG signature; we only
        // support uncompressed DIB entries.
        if entry.starts_with(&[0x89, b'P', b'N', b'G']) {
            return Err(Error::Unsupported);
        }
        // BITMAPINFOHEADER: size (u32), width (i32), height (i32, the
        // double height for XOR + AND mask), planes (u16), bit count
        // (u16), compression (u32), then pixel data.
        if entry.len() < 20 {
            return Err(Error::Truncated);
        }
        let dib_size = u32::from_le_bytes([entry[0], entry[1], entry[2], entry[3]]);
        let dib_width = i32::from_le_bytes([entry[4], entry[5], entry[6], entry[7]]);
        let dib_height = i32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);
        let bit_count = u16::from_le_bytes([entry[14], entry[15]]);
        let compression = u32::from_le_bytes([entry[16], entry[17], entry[18], entry[19]]);
        if dib_size < 40
            || dib_width != width as i32
            || (dib_height as u32) < height * 2
            || bit_count != 32
            || compression != 0
        {
            return Err(Error::Unsupported);
        }

        let stride = width as usize * 4;
        let pixel_bytes = stride * height as usize;
        let data_start = dib_size as usize;
        if entry.len() < data_start + pixel_bytes {
            return Err(Error::Truncated);
        }

        // Rows are stored bottom-up as BGRA; emit top-down ARGB.
        let mut data = Vec::with_capacity(pixel_bytes);
        for row in (0..height).rev() {
            let start = data_start + row as usize * stride;
            for px in entry[start..start + stride].chunks_exact(4) {
                data.push(px[3]);
                data.push(px[2]);
                data.push(px[1]);
                data.push(px[0]);
            }
        }
        out.push(Decoded {
            width,
            height,
            data,
        });
    }
    out.sort_by_key(|d| (d.width, d.height));
    Ok(out)
}

/// The bundled notification icons, decoded once at startup.
#[derive(Debug)]
pub struct IconSet {
    /// Status name ("Active", "Offline.Dark", ...) to decoded frames.
    by_name: BTreeMap<&'static str, Vec<Decoded>>,
    /// Prepared SNI pixmaps per icon name, built once with the set so
    /// `for_status` does not rebuild frame metadata on every DBus read.
    prepared: BTreeMap<&'static str, Vec<ksni::Icon>>,
}

/// Every bundled tray icon, embedded at compile time.
const EMBEDDED: &[(&str, &[u8])] = &[
    (
        "Active",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Active.ico"
        )),
    ),
    (
        "Error",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Error.ico"
        )),
    ),
    (
        "Inactive",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Inactive.ico"
        )),
    ),
    (
        "Offline",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Offline.ico"
        )),
    ),
    (
        "Offline.Dark",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Offline.Dark.ico"
        )),
    ),
    (
        "Paused",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Paused.ico"
        )),
    ),
    (
        "Paused.Dark",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Paused.Dark.ico"
        )),
    ),
    (
        "Synchronized",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Synchronized.ico"
        )),
    ),
    (
        "Synchronizing",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Synchronizing.ico"
        )),
    ),
    (
        "Warning",
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/icons/notification/Warning.ico"
        )),
    ),
];

impl IconSet {
    /// Decode all bundled icons. Panics on a broken embedded icon (a
    /// compile-time resource, so that is a build bug, not a runtime
    /// failure).
    pub fn load_embedded() -> Self {
        let mut by_name = BTreeMap::new();
        let mut prepared = BTreeMap::new();
        for (name, bytes) in EMBEDDED {
            let frames = decode_ico(bytes).expect("bundled icon decodes");
            let pixmaps = frames
                .iter()
                .map(|d| ksni::Icon {
                    width: d.width as i32,
                    height: d.height as i32,
                    data: d.data.clone(),
                })
                .collect();
            by_name.insert(*name, frames);
            prepared.insert(*name, pixmaps);
        }
        Self { by_name, prepared }
    }

    /// SNI pixmaps for one tray status. Status names mirror the upstream
    /// Windows app's AppIconStatus enum; only `offline` and `paused` have
    /// dark variants.
    pub fn for_status(&self, status: TrayStatus, dark: bool) -> Vec<ksni::Icon> {
        let name = match status {
            TrayStatus::Active => "Active",
            TrayStatus::Inactive => "Inactive",
            TrayStatus::Synchronized => "Synchronized",
            TrayStatus::Synchronizing => "Synchronizing",
            TrayStatus::Warning => "Warning",
            TrayStatus::Error => "Error",
            TrayStatus::Offline => {
                if dark {
                    "Offline.Dark"
                } else {
                    "Offline"
                }
            }
            TrayStatus::Paused => {
                if dark {
                    "Paused.Dark"
                } else {
                    "Paused"
                }
            }
        };
        match self.prepared.get(name) {
            Some(icons) => icons.clone(),
            None => Vec::new(),
        }
    }

    /// Frames for one named icon (tests).
    pub fn get(&self, name: &str) -> Option<&Vec<Decoded>> {
        self.by_name.get(name)
    }
}
