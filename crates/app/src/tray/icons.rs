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
        for (name, bytes) in EMBEDDED {
            by_name.insert(*name, decode_ico(bytes).expect("bundled icon decodes"));
        }
        Self { by_name }
    }

    /// SNI pixmaps for one tray status. Status names mirror the upstream
    /// Windows app's AppIconStatus enum; only `offline` has a dark variant.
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
        };
        match self.by_name.get(name) {
            Some(frames) => frames
                .iter()
                .map(|d| ksni::Icon {
                    width: d.width as i32,
                    height: d.height as i32,
                    data: d.data.clone(),
                })
                .collect(),
            None => Vec::new(),
        }
    }

    /// Frames for one named icon (tests).
    pub fn get(&self, name: &str) -> Option<&Vec<Decoded>> {
        self.by_name.get(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a single-entry ICO with one 32 bpp BI_RGB DIB frame.
    /// `pixels` are top-down BGRA rows.
    fn ico(width: u8, height: u8, pixels: &[u8]) -> Vec<u8> {
        assert_eq!(pixels.len(), width as usize * height as usize * 4);
        let dib_size = 40usize;
        let stride = width as usize * 4;
        let mut entry = vec![0u8; dib_size + stride * height as usize];
        entry[0..4].copy_from_slice(&(dib_size as u32).to_le_bytes());
        entry[4..8].copy_from_slice(&(width as i32).to_le_bytes());
        entry[8..12].copy_from_slice(&((height as i32) * 2).to_le_bytes());
        entry[12..14].copy_from_slice(&1u16.to_le_bytes()); // planes
        entry[14..16].copy_from_slice(&32u16.to_le_bytes()); // bit count
        // compression stays 0
        for row in 0..height as usize {
            let dst = dib_size + (height as usize - 1 - row) * stride;
            let src = row * stride;
            entry[dst..dst + stride].copy_from_slice(&pixels[src..src + stride]);
        }
        let mut out = Vec::new();
        out.extend_from_slice(&[0, 0, 1, 0, 1, 0]); // reserved, type, count
        out.push(width);
        out.push(height);
        out.extend_from_slice(&[0, 0, 0, 0]); // palette, reserved
        out.extend_from_slice(&32u16.to_le_bytes()); // bpp
        out.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        out.extend_from_slice(&22u32.to_le_bytes()); // offset after 6+16 header
        out.extend_from_slice(&entry);
        out
    }

    #[test]
    fn decoder_flips_bottom_up_rows() {
        // 2x1: DIB stores the bottom row first.
        let mut pixels = vec![0u8; 8];
        pixels[0..4].copy_from_slice(&[0, 0, 255, 255]); // blue (bottom)
        pixels[4..8].copy_from_slice(&[255, 0, 0, 255]); // red (top)
        let decoded = decode_ico(&ico(2, 1, &pixels)).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].width, 2);
        assert_eq!(decoded[0].height, 1);
        // Top row first: [a,r,g,b] = [255,255,0,0] (red).
        assert_eq!(&decoded[0].data[0..4], &[255, 255, 0, 0]);
        // Bottom row second: blue.
        assert_eq!(&decoded[0].data[4..8], &[255, 0, 0, 255]);
    }

    #[test]
    fn decoder_outputs_argb_byte_order() {
        // One pixel BGRA [0x11, 0x22, 0x33, 0x44] -> ARGB [0x44, 0x33, 0x22, 0x11].
        let decoded = decode_ico(&ico(1, 1, &[0x11, 0x22, 0x33, 0x44])).unwrap();
        assert_eq!(decoded[0].data, vec![0x44, 0x33, 0x22, 0x11]);
    }

    #[test]
    fn decoder_rejects_png_compressed_entry() {
        let mut bytes = ico(1, 1, &[1, 2, 3, 4]);
        // Overwrite the DIB at offset 22 with a PNG signature.
        bytes[22] = 0x89;
        bytes[23] = b'P';
        bytes[24] = b'N';
        bytes[25] = b'G';
        assert_eq!(decode_ico(&bytes), Err(Error::Unsupported));
    }

    #[test]
    fn decoder_rejects_truncated_input() {
        let bytes = ico(1, 1, &[1, 2, 3, 4]);
        for cut in [0usize, 5, 21, bytes.len() - 1] {
            assert_eq!(
                decode_ico(&bytes[..cut]),
                Err(Error::Truncated),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn decoder_rejects_wrong_bpp_or_compression() {
        let mut bytes = ico(1, 1, &[1, 2, 3, 4]);
        // bit count at offset 22+14
        bytes[22 + 14] = 8;
        assert_eq!(decode_ico(&bytes), Err(Error::Unsupported));
        let mut bytes = ico(1, 1, &[1, 2, 3, 4]);
        // compression at offset 22+16
        bytes[22 + 16] = 1;
        assert_eq!(decode_ico(&bytes), Err(Error::Unsupported));
    }

    #[test]
    fn decoder_sorts_sizes_ascending() {
        // Two entries, unsorted in the directory.
        let small = ico(1, 1, &[1, 2, 3, 4]);
        let large = ico(2, 2, &[9u8; 16]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0, 0, 1, 0, 2, 0]);
        // Entry 0: 2x2 at offset 38.
        bytes.extend_from_slice(&[2, 2, 0, 0, 0, 0, 32, 0]);
        bytes.extend_from_slice(&(large.len() as u32 - 22).to_le_bytes());
        bytes.extend_from_slice(&38u32.to_le_bytes());
        // Entry 1: 1x1 at offset 38 + large entry.
        bytes.extend_from_slice(&[1, 1, 0, 0, 0, 0, 32, 0]);
        let small_entry_len = small.len() - 22;
        bytes.extend_from_slice(&(small_entry_len as u32).to_le_bytes());
        bytes.extend_from_slice(&((38 + (large.len() - 22)) as u32).to_le_bytes());
        bytes.extend_from_slice(&large[22..]);
        bytes.extend_from_slice(&small[22..]);
        let decoded = decode_ico(&bytes).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].width, 1);
        assert_eq!(decoded[1].width, 2);
    }

    #[test]
    fn icon_set_maps_statuses_and_dark_variants() {
        let set = IconSet::load_embedded();
        assert!(!set.for_status(TrayStatus::Synchronized, false).is_empty());
        assert!(!set.for_status(TrayStatus::Offline, false).is_empty());
        assert!(!set.for_status(TrayStatus::Offline, true).is_empty());
        assert_eq!(
            set.for_status(TrayStatus::Offline, false)[0].data,
            set.get("Offline").unwrap()[0].data
        );
        assert_eq!(
            set.for_status(TrayStatus::Offline, true)[0].data,
            set.get("Offline.Dark").unwrap()[0].data
        );
        // Dark variants only for offline.
        assert_eq!(
            set.for_status(TrayStatus::Synchronized, true)[0].data,
            set.get("Synchronized").unwrap()[0].data
        );
        // Every status maps to a bundled icon.
        for status in [
            TrayStatus::Active,
            TrayStatus::Inactive,
            TrayStatus::Synchronized,
            TrayStatus::Synchronizing,
            TrayStatus::Warning,
            TrayStatus::Error,
        ] {
            assert!(!set.for_status(status, false).is_empty(), "{status:?}");
        }
    }
}
