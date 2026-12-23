//! Integration tests: the bundled .ico tray icons decode correctly and
//! the embedded set matches the files on disk.

use std::path::Path;

use rusty_drive::tray::icons::{IconSet, decode_ico};
use rusty_drive::uistate::TrayStatus;

const NAMES: [&str; 10] = [
    "Active",
    "Error",
    "Inactive",
    "Offline",
    "Offline.Dark",
    "Paused",
    "Paused.Dark",
    "Synchronized",
    "Synchronizing",
    "Warning",
];

/// Every bundled icon as the (status, dark) lookup that selects it.
const STATUS_MAP: [(TrayStatus, bool, &str); 10] = [
    (TrayStatus::Active, false, "Active"),
    (TrayStatus::Error, false, "Error"),
    (TrayStatus::Inactive, false, "Inactive"),
    (TrayStatus::Offline, false, "Offline"),
    (TrayStatus::Offline, true, "Offline.Dark"),
    (TrayStatus::Paused, false, "Paused"),
    (TrayStatus::Paused, true, "Paused.Dark"),
    (TrayStatus::Synchronized, false, "Synchronized"),
    (TrayStatus::Synchronizing, false, "Synchronizing"),
    (TrayStatus::Warning, false, "Warning"),
];

fn icon_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../resources/icons/notification")
        .join(format!("{name}.ico"))
}

#[test]
fn embedded_icons_decode_with_expected_sizes() {
    for name in NAMES {
        let frames = decode_ico(&std::fs::read(icon_path(name)).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let widths: Vec<u32> = frames.iter().map(|f| f.width).collect();
        let expected: Vec<u32> = if name == "Warning" {
            vec![16, 24, 36, 48, 64]
        } else {
            vec![16, 24, 32, 48, 64]
        };
        assert_eq!(widths, expected, "{name}: sizes ascending");
        for f in &frames {
            assert_eq!(
                f.data.len() as u32,
                f.width * f.height * 4,
                "{name} {0}x{1}: ARGB32 size",
                f.width,
                f.height
            );
        }
    }
}

#[test]
fn embedded_icons_have_real_alpha() {
    for name in NAMES {
        let frames = decode_ico(&std::fs::read(icon_path(name)).unwrap()).unwrap();
        let small = &frames[0]; // 16x16
        let alphas: std::collections::BTreeSet<u8> =
            small.data.chunks_exact(4).map(|px| px[0]).collect();
        assert!(
            alphas.contains(&0) && alphas.contains(&255) && alphas.len() > 2,
            "{name}: straight alpha expected, got {alphas:?}"
        );
    }
}

#[test]
fn inactive_16px_golden_pixels() {
    let frames = decode_ico(&std::fs::read(icon_path("Inactive")).unwrap()).unwrap();
    let d = &frames[0];
    let px = |x: u32, y: u32| {
        let i = (y * d.width + x) as usize * 4;
        &d.data[i..i + 4]
    };
    assert_eq!(px(0, 0), &[4, 128, 124, 143]);
    assert_eq!(px(8, 8), &[255, 95, 93, 105]);
    assert_eq!(px(0, 15), &[0, 0, 0, 0]);
}

#[test]
fn load_embedded_matches_files_on_disk() {
    let set = IconSet::load_embedded();
    for (status, dark, name) in STATUS_MAP {
        let from_disk = decode_ico(&std::fs::read(icon_path(name)).unwrap()).unwrap();
        let pix = set.for_status(status, dark);
        assert_eq!(pix.len(), from_disk.len(), "{name}: frame count");
        for (p, f) in pix.iter().zip(&from_disk) {
            assert_eq!(p.width as u32, f.width, "{name}: width");
            assert_eq!(p.height as u32, f.height, "{name}: height");
            assert_eq!(p.data, f.data, "{name}: pixels");
        }
    }
}
