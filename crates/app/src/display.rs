//! Window placement: which screen to go full-screen on, and a fixed window size for testing.
//!
//! `--monitor NAME` puts the clock full-screen on one output. NAME is an output name such as
//! `eDP-1` or `DP-2` on Linux, or `\\.\DISPLAY1` on Windows (case-insensitive; a unique prefix
//! is enough), `internal` for the built-in panel, or `default` to let the compositor choose.
//!
//! Steam Deck detection works on Linux and Windows. The vendor comes from DMI
//! (`/sys/class/dmi/id`) on Linux and from the SMBIOS values in the registry on Windows. The
//! built-in panel is the output named eDP / LVDS / DSI on Linux; on Windows it is the output
//! whose connection type `QueryDisplayConfig` reports as internal or embedded.
//!
//! `--size WxH` (with `--windowed`) opens the window at that logical size, e.g. `1280x800`
//! to preview the Steam Deck layout on a desktop.
//!
//! `--layout deck|desk` overrides the LAYOUT setting for the current run.

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::AppWindow;

/// Output names used for built-in laptop/handheld panels.
const INTERNAL_PREFIXES: &[&str] = &["edp", "lvds", "dsi"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenOn {
    Auto,
    Deck,
    Main,
}

impl OpenOn {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "deck" => Self::Deck,
            "main" => Self::Main,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Deck => "deck",
            Self::Main => "main",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutPref {
    Auto,
    Desk,
    Deck,
}

impl LayoutPref {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "desk" => Self::Desk,
            "deck" => Self::Deck,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Desk => "desk",
            Self::Deck => "deck",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextSize {
    Normal,
    Large,
}

impl TextSize {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "large" => Self::Large,
            _ => Self::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Large => "large",
        }
    }

    pub fn scale(self) -> f32 {
        match self {
            Self::Normal => 1.0,
            Self::Large => 1.15,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Default,
    Internal,
    Named(String),
}

pub fn is_steam_deck(vendor: &str, has_internal: bool) -> bool {
    vendor.trim() == "Valve" && has_internal
}

#[cfg_attr(windows, allow(dead_code))]
fn is_internal_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    INTERNAL_PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// The entries of `names` (winit monitor names) that are built-in panels.
fn internal_monitors(names: &[String]) -> Vec<String> {
    #[cfg(windows)]
    {
        let internal = win::internal_gdi_names();
        names
            .iter()
            .filter(|n| internal.iter().any(|i| i.eq_ignore_ascii_case(n)))
            .cloned()
            .collect()
    }
    #[cfg(not(windows))]
    {
        names
            .iter()
            .filter(|n| is_internal_name(n))
            .cloned()
            .collect()
    }
}

/// The system vendor and product name (`Valve` and `Jupiter` on an LCD Steam Deck). Empty
/// strings when they can't be read.
fn system_vendor_product() -> (String, String) {
    #[cfg(windows)]
    {
        (
            win::bios_string("SystemManufacturer"),
            win::bios_string("SystemProductName"),
        )
    }
    #[cfg(not(windows))]
    {
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        (
            read("/sys/class/dmi/id/sys_vendor"),
            read("/sys/class/dmi/id/product_name"),
        )
    }
}

#[cfg(windows)]
mod win {
    use std::ptr::null_mut;

    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY,
        QDC_ONLY_ACTIVE_PATHS,
    };
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    /// Reads a string from `HKLM\HARDWARE\DESCRIPTION\System\BIOS`, the SMBIOS values Windows
    /// copies from the firmware. Empty on any error.
    pub fn bios_string(value: &str) -> String {
        let key = wide(r"HARDWARE\DESCRIPTION\System\BIOS");
        let name = wide(value);
        let mut buf = [0u16; 256];
        let mut size = std::mem::size_of_val(&buf) as u32;
        // SAFETY: the key and value names are NUL-terminated and `size` is the byte size of `buf`.
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS {
            return String::new();
        }
        from_wide(&buf)
    }

    fn is_embedded(tech: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> bool {
        matches!(
            tech,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
        )
    }

    fn source_gdi_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
        let mut req = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        req.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        req.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        req.header.adapterId = path.sourceInfo.adapterId;
        req.header.id = path.sourceInfo.id;
        // SAFETY: `req` is a correctly sized and typed source-name request.
        let rc = unsafe { DisplayConfigGetDeviceInfo(&mut req.header) };
        (rc == ERROR_SUCCESS as i32).then(|| from_wide(&req.viewGdiDeviceName))
    }

    /// GDI device names (`\\.\DISPLAY1`, the names winit reports) of the active outputs that
    /// are built-in panels.
    pub fn internal_gdi_names() -> Vec<String> {
        // The configuration can change between the two calls, so retry a few times.
        for _ in 0..3 {
            let (mut n_paths, mut n_modes) = (0u32, 0u32);
            // SAFETY: both out-pointers are valid.
            let rc = unsafe {
                GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut n_paths, &mut n_modes)
            };
            if rc != ERROR_SUCCESS {
                break;
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n_paths as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); n_modes as usize];
            // SAFETY: the arrays hold `n_paths` and `n_modes` elements.
            let rc = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut n_paths,
                    paths.as_mut_ptr(),
                    &mut n_modes,
                    modes.as_mut_ptr(),
                    null_mut(),
                )
            };
            if rc == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if rc != ERROR_SUCCESS {
                break;
            }
            paths.truncate(n_paths as usize);
            return paths
                .iter()
                .filter(|p| is_embedded(p.targetInfo.outputTechnology))
                .filter_map(source_gdi_name)
                .collect();
        }
        tracing::warn!("QueryDisplayConfig failed; no built-in panel detected");
        Vec::new()
    }
}

pub fn resolve(cli: Option<&str>, setting: OpenOn, deck: bool) -> Target {
    if let Some(raw) = cli {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("default") {
            return Target::Default;
        }
        if trimmed.eq_ignore_ascii_case("internal") {
            return Target::Internal;
        }
        return Target::Named(trimmed.to_string());
    }
    match setting {
        OpenOn::Deck => Target::Internal,
        OpenOn::Main => Target::Default,
        OpenOn::Auto => {
            if deck {
                Target::Internal
            } else {
                Target::Default
            }
        }
    }
}

/// Parses `--size WxH`.
pub fn parse_size(args: &[String]) -> Option<(f32, f32)> {
    let v = args
        .iter()
        .position(|a| a == "--size")
        .and_then(|i| args.get(i + 1))?;
    let (w, h) = v.split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Returns the `--monitor` value, if given.
pub fn parse_monitor(args: &[String]) -> Option<String> {
    args.iter()
        .position(|a| a == "--monitor")
        .and_then(|i| args.get(i + 1))
        .cloned()
}

/// Returns the `--layout` override, if given.
pub fn parse_layout(args: &[String]) -> Option<LayoutPref> {
    let v = args
        .iter()
        .position(|a| a == "--layout")
        .and_then(|i| args.get(i + 1))?;
    match v.trim().to_ascii_lowercase().as_str() {
        "deck" => Some(LayoutPref::Deck),
        "desk" => Some(LayoutPref::Desk),
        _ => None,
    }
}

/// Places the window full-screen (unless `windowed` is true, in which case it only detects
/// whether we're running on a Steam Deck) and calls `on_placed(is_steam_deck, on_deck_panel)`.
pub fn go_fullscreen(
    ui: &AppWindow,
    cli_monitor: Option<String>,
    setting: OpenOn,
    windowed: bool,
    on_placed: impl FnOnce(bool, bool) + 'static,
) {
    let weak = ui.as_weak();
    let spawned = slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        let window = match ui.window().winit_window().await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!("no winit window ({e}); using the default screen");
                if !windowed {
                    ui.window().set_fullscreen(true);
                }
                on_placed(false, false);
                return;
            }
        };
        let monitors: Vec<_> = window.available_monitors().collect();
        let names: Vec<String> = monitors.iter().filter_map(|m| m.name()).collect();
        tracing::info!(?names, "available monitors");

        let internal = internal_monitors(&names);
        let (vendor, product) = system_vendor_product();
        tracing::debug!(vendor = %vendor.trim(), product = %product.trim(), ?internal, "system");
        let deck = is_steam_deck(&vendor, !internal.is_empty());
        if deck {
            tracing::info!(product = %product.trim(), "Steam Deck detected");
        }

        if windowed {
            on_placed(deck, false);
            return;
        }

        let target = resolve(cli_monitor.as_deref(), setting, deck);
        let placed_on_deck_panel = match target {
            Target::Default => {
                ui.window().set_fullscreen(true);
                false
            }
            Target::Internal => {
                let pick = pick_monitor(&names, &internal, "internal").and_then(|name| {
                    monitors
                        .into_iter()
                        .find(|m| m.name().as_deref() == Some(name))
                });
                match pick {
                    Some(m) => {
                        tracing::info!(monitor = ?m.name(), "going full-screen on built-in panel");
                        window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(Some(m))));
                        deck
                    }
                    None => {
                        tracing::warn!(
                            ?names,
                            "built-in panel not found; using the default screen"
                        );
                        ui.window().set_fullscreen(true);
                        false
                    }
                }
            }
            Target::Named(wanted) => {
                let pick = pick_monitor(&names, &internal, &wanted).and_then(|name| {
                    monitors
                        .into_iter()
                        .find(|m| m.name().as_deref() == Some(name))
                });
                match pick {
                    Some(m) => {
                        let m_name = m.name().unwrap_or_default();
                        let on_internal = internal.contains(&m_name);
                        tracing::info!(monitor = %m_name, "going full-screen");
                        window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(Some(m))));
                        deck && on_internal
                    }
                    None => {
                        tracing::warn!(
                            wanted,
                            ?names,
                            "monitor not found; using the default screen"
                        );
                        ui.window().set_fullscreen(true);
                        false
                    }
                }
            }
        };
        on_placed(deck, placed_on_deck_panel);
    });
    if let Err(e) = spawned {
        tracing::warn!("could not place window ({e}); using the default screen");
        if !windowed {
            ui.window().set_fullscreen(true);
        }
    }
}

/// Chooses an output name for `wanted` (`internal`, an exact name, or a unique prefix).
/// `internal` lists the names that are built-in panels.
fn pick_monitor<'a>(names: &'a [String], internal: &[String], wanted: &str) -> Option<&'a str> {
    let wanted = wanted.to_ascii_lowercase();
    let lower = |n: &String| n.to_ascii_lowercase();
    if wanted == "internal" {
        return names
            .iter()
            .find(|n| internal.contains(n))
            .map(String::as_str);
    }
    if let Some(n) = names.iter().find(|n| lower(n) == wanted) {
        return Some(n);
    }
    let mut prefixed = names.iter().filter(|n| lower(n).starts_with(&wanted));
    match (prefixed.next(), prefixed.next()) {
        (Some(n), None) => Some(n),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn internal_names() {
        assert!(is_internal_name("eDP-1"));
        assert!(is_internal_name("DSI-1"));
        assert!(!is_internal_name("DP-1"));
        assert!(!is_internal_name(r"\\.\DISPLAY1"));
    }

    #[test]
    fn internal_picks_from_list() {
        let n = names(&["DP-1", "eDP-1"]);
        assert_eq!(
            pick_monitor(&n, &names(&["eDP-1"]), "internal"),
            Some("eDP-1")
        );
        assert_eq!(pick_monitor(&n, &[], "internal"), None);
        let w = names(&[r"\\.\DISPLAY1", r"\\.\DISPLAY2"]);
        let wi = names(&[r"\\.\DISPLAY2"]);
        assert_eq!(pick_monitor(&w, &wi, "internal"), Some(r"\\.\DISPLAY2"));
    }

    #[test]
    fn exact_and_prefix() {
        let n = names(&["DP-1", "DP-2", "eDP-1"]);
        assert_eq!(pick_monitor(&n, &[], "dp-2"), Some("DP-2"));
        assert_eq!(pick_monitor(&n, &[], "DP"), None); // ambiguous
        assert_eq!(pick_monitor(&n, &[], "e"), Some("eDP-1"));
    }

    #[test]
    fn size_flag() {
        let a = names(&["x", "--size", "1280x800"]);
        assert_eq!(parse_size(&a), Some((1280.0, 800.0)));
        assert_eq!(parse_size(&names(&["--size", "big"])), None);
    }

    #[test]
    fn steam_deck_detection() {
        assert!(is_steam_deck("Valve\n", true));
        assert!(!is_steam_deck("Valve\n", false));
        assert!(!is_steam_deck("LENOVO", true));
        assert!(!is_steam_deck("", true));
    }

    #[test]
    fn resolve_priority() {
        assert_eq!(
            resolve(Some("default"), OpenOn::Deck, true),
            Target::Default
        );
        assert_eq!(
            resolve(Some("DP-1"), OpenOn::Auto, true),
            Target::Named("DP-1".to_string())
        );
        assert_eq!(resolve(None, OpenOn::Deck, false), Target::Internal);
        assert_eq!(resolve(None, OpenOn::Main, true), Target::Default);
        assert_eq!(resolve(None, OpenOn::Auto, true), Target::Internal);
        assert_eq!(resolve(None, OpenOn::Auto, false), Target::Default);
    }
}
