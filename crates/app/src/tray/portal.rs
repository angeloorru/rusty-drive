//! Dark color scheme detection without Qt: the freedesktop settings
//! portal first, then a kdeglobals background luminance fallback. The
//! `offline` and `paused` tray icons have dark variants.
//!
//! [`watch_dark`] keeps a shared flag live through the portal's
//! `SettingChanged` signal, so a theme switch lands without polling;
//! [`read_dark`] is the one-shot reader used as a fallback.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Portal namespace and key of the color-scheme setting.
const APPEARANCE_NS: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";

/// How often [`watch_dark`] re-reads when the portal signal is not
/// available (sessions without a portal backend). Only a fallback: the
/// signal path updates within milliseconds.
const WATCH_FALLBACK_INTERVAL: Duration = Duration::from_secs(30);

/// True when the system prefers a dark appearance. The portal value
/// tracks the live Plasma palette; the kdeglobals fallback covers
/// sessions without the portal backend.
pub fn read_dark() -> bool {
    portal_dark().unwrap_or_else(|| kdeglobals_dark_in(&crate::xdg::config_dir()))
}

/// Keep `cell` in sync with the system color scheme on its own thread:
/// an initial read, then live `SettingChanged` signals from the portal.
/// Without a session bus the thread stores one initial read and exits;
/// without the signal path it falls back to a slow re-read loop.
pub fn watch_dark(cell: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new()
        .name("rd-dark".into())
        .spawn(move || watch(cell));
}

fn watch(cell: Arc<AtomicBool>) {
    use zbus::blocking::{Connection, Proxy};

    let Ok(conn) = Connection::session() else {
        cell.store(read_dark(), Ordering::Relaxed);
        return;
    };
    let Ok(proxy) = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    ) else {
        cell.store(read_dark(), Ordering::Relaxed);
        return;
    };
    if let Some(dark) = read_portal(&proxy) {
        cell.store(dark, Ordering::Relaxed);
    }
    match proxy.receive_signal("SettingChanged") {
        Ok(signals) => {
            for msg in signals {
                if let Some(dark) = parse_signal(&msg) {
                    cell.store(dark, Ordering::Relaxed);
                }
            }
        }
        // No signal support on this portal backend: keep the flag
        // reasonably fresh with slow re-reads instead of polling fast.
        Err(_) => loop {
            std::thread::sleep(WATCH_FALLBACK_INTERVAL);
            cell.store(read_dark(), Ordering::Relaxed);
        },
    }
}

/// The kdeglobals fallback with an explicit config directory (tests).
pub fn kdeglobals_dark_in(config_dir: &std::path::Path) -> bool {
    let path = config_dir.join("kdeglobals");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    luminance_classify(&text).unwrap_or(false)
}

/// portal `color-scheme` value to dark preference: 0 = no preference,
/// 1 = prefer dark, 2 = prefer light, anything else = no preference.
#[doc(hidden)]
pub fn classify(value: u32) -> Option<bool> {
    match value {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

fn portal_dark() -> Option<bool> {
    let conn = zbus::blocking::Connection::session().ok()?;
    let proxy = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )
    .ok()?;
    read_portal(&proxy)
}

/// Read the portal's color-scheme value through an existing proxy.
fn read_portal(proxy: &zbus::blocking::Proxy<'_>) -> Option<bool> {
    let value: zbus::zvariant::OwnedValue = proxy
        .call("ReadOne", &(APPEARANCE_NS, COLOR_SCHEME_KEY))
        .ok()?;
    classify_value(value)
}

/// The portal's (possibly double-wrapped) variant value to a dark
/// preference.
#[doc(hidden)]
pub fn classify_value(value: zbus::zvariant::OwnedValue) -> Option<bool> {
    // The value is a variant containing a u32; some portal stacks wrap
    // it in a second variant layer.
    let u = value.clone().try_into().ok().or_else(|| {
        let inner: zbus::zvariant::Value = value.into();
        inner.try_into().ok()
    })?;
    classify(u)
}

/// A `SettingChanged` signal to a dark preference, when it is the
/// appearance color-scheme key (other settings change all the time).
#[doc(hidden)]
pub fn parse_signal(msg: &zbus::Message) -> Option<bool> {
    let (namespace, key, value): (String, String, zbus::zvariant::OwnedValue) =
        msg.body().deserialize().ok()?;
    if namespace != APPEARANCE_NS || key != COLOR_SCHEME_KEY {
        return None;
    }
    classify_value(value)
}

/// Parse a kdeglobals INI text: the `[Colors:Window]` section's
/// `BackgroundNormal` key ("r,g,b" or "#rrggbb") classified by
/// luminance, with dark meaning under 128.
#[doc(hidden)]
pub fn luminance_classify(text: &str) -> Option<bool> {
    let mut in_window_section = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix('[') {
            in_window_section = rest.strip_suffix(']') == Some("Colors:Window");
            continue;
        }
        if !in_window_section {
            continue;
        }
        let Some(value) = line.strip_prefix("BackgroundNormal=") else {
            continue;
        };
        let (r, g, b) = parse_rgb(value)?;
        let luminance = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
        return Some(luminance < 128.0);
    }
    None
}

/// "r,g,b" or "#rrggbb" to components.
fn parse_rgb(value: &str) -> Option<(u8, u8, u8)> {
    if let Some(hex) = value.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok()?;
        return Some(((n >> 16) as u8, (n >> 8) as u8, n as u8));
    }
    let mut parts = value.split(',');
    let r = parts.next()?.trim().parse().ok()?;
    let g = parts.next()?.trim().parse().ok()?;
    let b = parts.next()?.trim().parse().ok()?;
    Some((r, g, b))
}
