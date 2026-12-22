//! Dark color scheme detection without Qt: the freedesktop settings
//! portal first, then a kdeglobals background luminance fallback. Only
//! the `offline` tray icon has a dark variant.

/// True when the system prefers a dark appearance. The portal value
/// tracks the live Plasma palette; the kdeglobals fallback covers
/// sessions without the portal backend.
pub fn read_dark() -> bool {
    portal_dark().unwrap_or_else(|| kdeglobals_dark_in(&crate::xdg::config_dir()))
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
    use zbus::blocking::{Connection, Proxy};

    let conn = Connection::session().ok()?;
    let proxy = Proxy::new(
        &conn,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )
    .ok()?;
    let value: zbus::zvariant::OwnedValue = proxy
        .call("ReadOne", &("org.freedesktop.appearance", "color-scheme"))
        .ok()?;
    // The value is a variant containing a u32; some portal stacks wrap it
    // in a second variant layer.
    let u = value.clone().try_into().ok().or_else(|| {
        let inner: zbus::zvariant::Value = value.into();
        inner.try_into().ok()
    })?;
    classify(u)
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
