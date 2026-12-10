//! Window placement: which screen to go full-screen on, and a fixed window size for testing.
//!
//! `--monitor NAME` puts the clock full-screen on one output. NAME is an output name such as
//! `eDP-1` or `DP-2` (case-insensitive; a unique prefix is enough), `internal` for the
//! built-in panel (eDP / LVDS / DSI), or `default` to let the compositor choose.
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

pub fn has_internal_panel(names: &[String]) -> bool {
    names.iter().any(|n| is_internal_name(n))
}

fn is_internal_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    INTERNAL_PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn read_dmi(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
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

        let vendor = read_dmi("/sys/class/dmi/id/sys_vendor");
        let product = read_dmi("/sys/class/dmi/id/product_name");
        let deck = is_steam_deck(&vendor, has_internal_panel(&names));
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
                let pick = pick_monitor(&names, "internal")
                    .and_then(|name| monitors.into_iter().find(|m| m.name().as_deref() == Some(name)));
                match pick {
                    Some(m) => {
                        tracing::info!(monitor = ?m.name(), "going full-screen on built-in panel");
                        window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(Some(m))));
                        deck
                    }
                    None => {
                        tracing::warn!(?names, "built-in panel not found; using the default screen");
                        ui.window().set_fullscreen(true);
                        false
                    }
                }
            }
            Target::Named(wanted) => {
                let pick = pick_monitor(&names, &wanted)
                    .and_then(|name| monitors.into_iter().find(|m| m.name().as_deref() == Some(name)));
                match pick {
                    Some(m) => {
                        let m_name = m.name().unwrap_or_default();
                        let on_internal = is_internal_name(&m_name);
                        tracing::info!(monitor = %m_name, "going full-screen");
                        window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(Some(m))));
                        deck && on_internal
                    }
                    None => {
                        tracing::warn!(wanted, ?names, "monitor not found; using the default screen");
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
fn pick_monitor<'a>(names: &'a [String], wanted: &str) -> Option<&'a str> {
    let wanted = wanted.to_ascii_lowercase();
    let lower = |n: &String| n.to_ascii_lowercase();
    if wanted == "internal" {
        return names
            .iter()
            .find(|n| INTERNAL_PREFIXES.iter().any(|p| lower(n).starts_with(p)))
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
    fn internal_finds_edp() {
        let n = names(&["DP-1", "eDP-1"]);
        assert_eq!(pick_monitor(&n, "internal"), Some("eDP-1"));
        assert_eq!(pick_monitor(&names(&["DP-1", "HDMI-A-1"]), "internal"), None);
    }

    #[test]
    fn exact_and_prefix() {
        let n = names(&["DP-1", "DP-2", "eDP-1"]);
        assert_eq!(pick_monitor(&n, "dp-2"), Some("DP-2"));
        assert_eq!(pick_monitor(&n, "DP"), None); // ambiguous
        assert_eq!(pick_monitor(&n, "e"), Some("eDP-1"));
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
        assert_eq!(resolve(Some("default"), OpenOn::Deck, true), Target::Default);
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
