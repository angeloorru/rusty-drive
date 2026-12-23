use rusty_drive::tray::icons::*;
use rusty_drive::uistate::TrayStatus;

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
    // Dark variants exist only for offline and paused: the dark lookup
    // returns different pixels there, and falls back to the light icon
    // for every other status.
    assert_ne!(
        set.for_status(TrayStatus::Offline, false)[0].data,
        set.for_status(TrayStatus::Offline, true)[0].data
    );
    assert_ne!(
        set.for_status(TrayStatus::Paused, false)[0].data,
        set.for_status(TrayStatus::Paused, true)[0].data
    );
    assert_eq!(
        set.for_status(TrayStatus::Synchronized, false)[0].data,
        set.for_status(TrayStatus::Synchronized, true)[0].data
    );
    // Every status maps to a bundled icon, in both color schemes.
    for status in [
        TrayStatus::Active,
        TrayStatus::Inactive,
        TrayStatus::Synchronized,
        TrayStatus::Synchronizing,
        TrayStatus::Warning,
        TrayStatus::Error,
        TrayStatus::Offline,
        TrayStatus::Paused,
    ] {
        assert!(!set.for_status(status, false).is_empty(), "{status:?}");
        assert!(!set.for_status(status, true).is_empty(), "{status:?} dark");
    }
}

#[test]
fn decoder_rejects_nonzero_reserved_and_zero_count() {
    // Reserved field must be zero.
    let mut bytes = ico(1, 1, &[1, 2, 3, 4]);
    bytes[0] = 1;
    assert_eq!(decode_ico(&bytes), Err(Error::Unsupported));
    // Entry count must be nonzero.
    let mut bytes = ico(1, 1, &[1, 2, 3, 4]);
    bytes[4] = 0;
    bytes[5] = 0;
    assert_eq!(decode_ico(&bytes), Err(Error::Unsupported));
}

#[test]
fn decoder_treats_zero_height_as_256() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&[0, 0, 1, 0, 1, 0]); // reserved, kind, count=1
    bytes.extend_from_slice(&[1, 0, 0, 0, 0, 0, 32, 0]); // 1 wide, height byte 0
    bytes.extend_from_slice(&((40 + 1024) as u32).to_le_bytes()); // entry size
    bytes.extend_from_slice(&22u32.to_le_bytes()); // data offset
    bytes.extend_from_slice(&40u32.to_le_bytes()); // BITMAPINFOHEADER size
    bytes.extend_from_slice(&1i32.to_le_bytes()); // width
    bytes.extend_from_slice(&512i32.to_le_bytes()); // double height (XOR+AND)
    bytes.extend_from_slice(&1u16.to_le_bytes()); // planes
    bytes.extend_from_slice(&32u16.to_le_bytes()); // bpp
    bytes.extend_from_slice(&0u32.to_le_bytes()); // compression
    bytes.extend_from_slice(&[0u8; 20]); // rest of BITMAPINFOHEADER
    bytes.extend_from_slice(&vec![0u8; 1024]); // pixel data

    let decoded = decode_ico(&bytes).unwrap();
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].height, 256);
}

#[test]
fn decoder_rejects_short_directory_entries() {
    let full = ico(1, 1, &[1, 2, 3, 4]);
    // A valid header whose data area is shorter than a BITMAPINFOHEADER.
    let short = &full[..22 + 19];
    assert_eq!(decode_ico(short), Err(Error::Truncated));
}

#[test]
fn decoder_rejects_entries_with_missing_pixel_data() {
    // The entry claims a 2x2 32bpp image but the data stops early.
    let full = ico(2, 2, &[9u8; 16]);
    let short = &full[..22 + 40 + 8];
    assert_eq!(decode_ico(short), Err(Error::Truncated));
}
