//! Window placement: which screen to go full-screen on, and a fixed window size for testing.
//!
//! `--monitor NAME` puts the clock full-screen on one output. NAME is an output name such as
//! `eDP-1` or `DP-2` (case-insensitive; a unique prefix is enough), or `internal` for the
//! built-in panel (eDP / LVDS / DSI). On a docked Steam Deck, `--monitor internal` keeps the
//! clock on the Deck's own screen while the external monitor stays the main display.
//!
//! `--size WxH` (with `--windowed`) opens the window at that logical size, e.g. `1280x800`
//! to preview the Steam Deck layout on a desktop.

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::AppWindow;

/// Output names used for built-in laptop/handheld panels.
const INTERNAL_PREFIXES: &[&str] = &["edp", "lvds", "dsi"];

/// Parses `--size WxH`.
pub fn parse_size(args: &[String]) -> Option<(f32, f32)> {
    let v = args.iter().position(|a| a == "--size").and_then(|i| args.get(i + 1))?;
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

/// Goes full-screen, on `monitor` if given, else wherever the compositor puts the window.
pub fn go_fullscreen(ui: &AppWindow, monitor: Option<String>) {
    let Some(wanted) = monitor else {
        ui.window().set_fullscreen(true);
        return;
    };
    // The winit window only exists once the event loop runs; wait for it.
    let weak = ui.as_weak();
    let spawned = slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        let window = match ui.window().winit_window().await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!("no winit window ({e}); using the default screen");
                ui.window().set_fullscreen(true);
                return;
            }
        };
        let monitors: Vec<_> = window.available_monitors().collect();
        let names: Vec<String> = monitors.iter().filter_map(|m| m.name()).collect();
        tracing::info!(?names, "available monitors");
        let pick = pick_monitor(&names, &wanted)
            .and_then(|name| monitors.into_iter().find(|m| m.name().as_deref() == Some(name)));
        match pick {
            Some(m) => {
                tracing::info!(monitor = ?m.name(), "going full-screen");
                window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(Some(m))));
            }
            None => {
                tracing::warn!(wanted, ?names, "monitor not found; using the default screen");
                ui.window().set_fullscreen(true);
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("could not place window ({e}); using the default screen");
        ui.window().set_fullscreen(true);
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
}
