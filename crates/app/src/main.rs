// Release builds on Windows are GUI apps: no console window behind the clock.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use chrono::{Datelike, Local, Timelike};
use clock_core::{spoken::spoken_time, Store};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

mod assistant;
mod config;
mod dashboard;
mod display;
mod email;
mod google_controller;
#[cfg(target_os = "linux")]
mod inhibit;
#[cfg(windows)]
#[path = "inhibit_windows.rs"]
mod inhibit;
mod leaf;
mod leaf_task;
mod night;
mod ringing;
mod secrets;
mod sound;
mod tools;
mod voice_ui;
mod weather;

slint::include_modules!();

const DEFAULT_IDLE_MINUTES: u64 = 5; // Settings → Idle screen
const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
const DEFAULT_OLLAMA_MODEL: &str = "llama3.2:3b";
const DEFAULT_CLOUD_PROVIDER: &str = "ANTHROPIC";
const DEFAULT_CLOUD_MODEL: &str = "claude-opus-5-5";
const DEFAULT_CLOCK_FACE: &str = "tide";
/// Every clock face id the UI knows (docs/DECK-REDESIGN-AGENT.md §2.1).
const CLOCK_FACES: [&str; 4] = ["tide", "track", "hour-first", "spoken"];
/// Faces removed in the Deck redesign. A saved one is replaced with the default.
const OLD_CLOCK_FACES: [&str; 5] = ["digital", "chronograph", "split-flap", "tape", "dot-matrix"];
/// Burn-in drift cycle on the idle screen, one step per minute (px).
const DRIFT: [(f32, f32); 6] = [
    (0., 0.),
    (3., 2.),
    (-2., 3.),
    (-3., -1.),
    (2., -3.),
    (1., 1.),
];

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                // arboard warns about GNOME lacking wlr-data-control; harmless.
                .unwrap_or_else(|_| "info,arboard=error".into()),
        )
        .init();
    let windowed = std::env::args().any(|a| a == "--windowed");

    let store = Rc::new(Store::open(&Store::default_path())?);
    // `--idle-minutes N` overrides the saved setting for this run (handy for testing).
    let args: Vec<String> = std::env::args().collect();
    let cli_idle = args
        .iter()
        .position(|a| a == "--idle-minutes")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<f64>().ok());
    let saved_idle = store
        .get_setting("idle_minutes")?
        .and_then(|v| v.parse::<f64>().ok());
    let idle_timeout = Duration::from_secs_f64(
        60.0 * cli_idle
            .or(saved_idle)
            .unwrap_or(DEFAULT_IDLE_MINUTES as f64),
    );

    // Keep GNOME from blanking the screen. Not fatal if unavailable (e.g. non-GNOME session).
    let _inhibit = inhibit::IdleInhibit::acquire()
        .inspect_err(|e| tracing::warn!("could not inhibit idle: {e}"))
        .ok();

    let ui = AppWindow::new()?;
    let night_settings = night::Settings::load(&store)?;
    ui.set_night_enabled(night_settings.enabled);
    ui.set_night_start(night_settings.start.clone().into());
    ui.set_night_end(night_settings.end.clone().into());
    ui.set_night_dim(night_settings.dim_level);
    ui.set_night_mode(night::is_night(
        night_settings.enabled,
        &night_settings.start,
        &night_settings.end,
        Local::now().time(),
    ));
    // Matches the launcher's file name and StartupWMClass, so GNOME shows the
    // right name and icon for the window. Needs the platform (created with the
    // window) and must happen before the window is shown.
    if let Err(e) = slint::set_xdg_app_id("smart-clock") {
        tracing::warn!("couldn't set the app id: {e}");
    }
    let theme = ui.global::<Theme>();
    theme.set_dark(store.get_setting("theme")?.as_deref() != Some("light"));
    ui.set_clock_face(load_clock_face(&store)?.into());
    if store.get_setting("start_on")?.as_deref() == Some("idle") {
        ui.set_screen(Screen::Idle);
    }
    ui.set_tz_label(Local::now().format("%Z").to_string().into());

    let last_activity = Rc::new(Cell::new(Instant::now()));

    // Pointer movement or typing → dashboard + reset idle timer
    let activity: Rc<dyn Fn()> = {
        let weak = ui.as_weak();
        let last = last_activity.clone();
        Rc::new(move || {
            last.set(Instant::now());
            if let Some(ui) = weak.upgrade() {
                if ui.get_screen() == Screen::Idle {
                    ui.set_screen(Screen::Dashboard);
                }
            }
        })
    };
    ui.on_activity({
        let a = activity.clone();
        move || a()
    });
    let dash = dashboard::DashController::install(&ui, store.clone(), {
        let a = activity.clone();
        move || a()
    });
    dash.dashboard_shown(&ui);
    let google = google_controller::GoogleController::install(&ui, store.clone())?;
    let leaf_demo = args.iter().any(|a| a == "--leaf-demo");
    let leaf = leaf_task::LeafController::install(&ui, store.clone(), leaf_demo)?;
    dash.set_google_sync_hook({
        let google = google.clone();
        move || google.request_sync()
    });
    let ringer = ringing::Ringer::install(&ui, store.clone(), dash.clone(), leaf.clone());
    let weather = weather::WeatherController::install(&ui, store.clone());
    dash.set_location_hook({
        let w = weather.clone();
        move |q| w.set_location(q)
    });
    let assistant =
        assistant::AssistantController::install(&ui, store.clone(), weather.clone(), dash.clone())?;
    let local_url = store
        .get_setting("ollama_url")?
        .unwrap_or_else(|| DEFAULT_OLLAMA_URL.to_string());
    let local_model = store
        .get_setting("ollama_model")?
        .unwrap_or_else(|| DEFAULT_OLLAMA_MODEL.to_string());
    // config.toml values win over Settings, and lock those fields there.
    config::write_template();
    let file_config = config::load();
    {
        let c = ui.global::<ConfigFile>();
        c.set_path(config::path().display().to_string().into());
        c.set_cloud_key(file_config.cloud.is_some());
        c.set_cloud_model(
            file_config
                .cloud
                .as_ref()
                .is_some_and(|g| g.model.is_some()),
        );
        c.set_leaf_url(file_config.leaf_url.is_some());
    }
    let cloud_provider = store
        .get_setting("cloud_provider")?
        .unwrap_or_else(|| DEFAULT_CLOUD_PROVIDER.to_string());
    let cloud_model = store
        .get_setting("cloud_model")?
        .unwrap_or_else(|| DEFAULT_CLOUD_MODEL.to_string());
    let cloud_provider = match file_config.cloud {
        Some(_) => "GEMINI".to_string(),
        None => cloud_provider,
    };
    let cloud_model = match &file_config.cloud {
        Some(g) => g
            .model
            .clone()
            .unwrap_or_else(|| ai::gemini::DEFAULT_MODEL.to_string()),
        None => cloud_model,
    };
    let legacy_api_key = store.get_setting("cloud_api_key")?;
    let keyring_api_key = secrets::get_blocking("cloud-api-key");
    let api_key = match keyring_api_key {
        Ok(Some(key)) => key,
        keyring_result => {
            if let Err(e) = keyring_result {
                tracing::warn!("loading cloud API key from the system keyring failed: {e:#}");
            }
            match legacy_api_key.as_deref().filter(|key| !key.is_empty()) {
                Some(key) => match secrets::set_blocking("cloud-api-key", Some(key)) {
                    Ok(()) => key.to_owned(),
                    Err(e) => {
                        tracing::warn!(
                            "migrating cloud API key to the system keyring failed: {e:#}"
                        );
                        String::new()
                    }
                },
                None => String::new(),
            }
        }
    };
    if let Err(e) = store.delete_setting("cloud_api_key") {
        tracing::warn!("removing legacy cloud API key from settings failed: {e}");
    }
    ui.set_ai_local_url(local_url.clone().into());
    ui.set_ai_local_model(local_model.clone().into());
    ui.set_ai_cloud_provider(cloud_provider.clone().into());
    ui.set_ai_cloud_model(cloud_model.clone().into());
    ui.set_ai_api_key(api_key.clone().into());
    ui.set_ai_local_status(ui.global::<Chat>().get_local_status());
    let initial_cloud_status = cloud_status(
        &cloud_provider,
        file_config
            .cloud
            .as_ref()
            .map_or(api_key.as_str(), |g| g.key.as_str()),
    );
    ui.global::<Chat>()
        .set_cloud_status(initial_cloud_status.into());
    ui.set_ai_cloud_status(initial_cloud_status.into());
    dash.set_ask_hook({
        let a = assistant.clone();
        move |ui, q| a.ask(ui, q)
    });
    let voice = voice_ui::VoiceController::install(&ui, store.clone())?;
    assistant.set_voice(voice.clone());
    dash.set_speak_hook({
        let v = voice.clone();
        move |ui, summary| {
            if v.request_started(voice_ui::VoiceBox::Dash) {
                v.say(ui, &voice_ui::speakable(summary));
            }
        }
    });
    ui.on_save_settings({
        let weak = ui.as_weak();
        let file_key = file_config.cloud.as_ref().map(|g| g.key.clone());
        let store = store.clone();
        let google = google.clone();
        move |local_url: slint::SharedString,
              local_model: slint::SharedString,
              cloud_provider: slint::SharedString,
              cloud_model: slint::SharedString,
              api_key: slint::SharedString,
              google_client_id: slint::SharedString,
              google_tasks: bool,
              night_enabled: bool,
              night_start: slint::SharedString,
              night_end: slint::SharedString,
              night_dim: f32| {
            let local_url = local_url.as_str().trim();
            let local_model = local_model.as_str().trim();
            let cloud_provider = cloud_provider.as_str().trim().to_uppercase();
            let cloud_model = cloud_model.as_str().trim();
            let api_key = api_key.as_str().trim();
            let google_client_id = google_client_id.as_str().trim();
            let night_start = night_start.as_str().trim();
            let night_end = night_end.as_str().trim();
            if night::parse_12h(night_start).is_none()
                || night::parse_12h(night_end).is_none()
                || !night_dim.is_finite()
                || !(0.0..=0.9).contains(&night_dim)
            {
                tracing::warn!("invalid night dimming settings; changes were not saved");
                if let Some(ui) = weak.upgrade() {
                    ui.set_settings_save_status("INVALID NIGHT SETTINGS".into());
                }
                return;
            }
            let mut save_succeeded = true;
            if let Err(e) = store.set_setting("ollama_url", local_url) {
                tracing::warn!("saving ollama_url failed: {e}");
                save_succeeded = false;
            }
            if let Err(e) = store.set_setting("ollama_model", local_model) {
                tracing::warn!("saving ollama_model failed: {e}");
                save_succeeded = false;
            }
            if let Err(e) = store.set_setting("cloud_provider", &cloud_provider) {
                tracing::warn!("saving cloud_provider failed: {e}");
                save_succeeded = false;
            }
            if let Err(e) = store.set_setting("cloud_model", cloud_model) {
                tracing::warn!("saving cloud_model failed: {e}");
                save_succeeded = false;
            }
            for (key, value) in [
                ("night_enabled", night_enabled.to_string()),
                ("night_start", night_start.to_owned()),
                ("night_end", night_end.to_owned()),
                ("night_dim_level", night_dim.to_string()),
            ] {
                if let Err(e) = store.set_setting(key, &value) {
                    tracing::warn!(setting = key, "saving night dimming setting failed: {e}");
                    save_succeeded = false;
                }
            }
            // A key from config.toml stays there; the keyring isn't touched.
            let key_saved = file_key.is_some()
                || match secrets::set_blocking(
                    "cloud-api-key",
                    (!api_key.is_empty()).then_some(api_key),
                ) {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!("saving cloud API key to the system keyring failed: {e:#}");
                        false
                    }
                };
            if !key_saved {
                save_succeeded = false;
            }
            let reconnect_required = match google.save_preferences(google_client_id, google_tasks) {
                Ok(reconnect_required) => reconnect_required,
                Err(e) => {
                    tracing::warn!("saving Google settings failed: {e:#}");
                    save_succeeded = false;
                    false
                }
            };
            if let Some(ui) = weak.upgrade() {
                let chat = ui.global::<Chat>();
                chat.set_local_model(local_model.into());
                chat.set_local_address(local_url.into());
                let status = if key_saved {
                    cloud_status(&cloud_provider, file_key.as_deref().unwrap_or(api_key))
                } else {
                    "NOT SET UP"
                };
                chat.set_cloud_status(status.into());
                ui.set_ai_cloud_status(status.into());
                ui.set_ai_local_url(local_url.into());
                ui.set_ai_local_model(local_model.into());
                ui.set_ai_cloud_provider(cloud_provider.into());
                ui.set_ai_cloud_model(cloud_model.into());
                ui.set_ai_api_key(api_key.into());
                ui.set_google_client_id(google_client_id.into());
                ui.set_google_tasks(google_tasks);
                ui.set_night_enabled(night_enabled);
                ui.set_night_start(night_start.into());
                ui.set_night_end(night_end.into());
                ui.set_night_dim(night_dim);
                ui.set_night_mode(night::is_night(
                    night_enabled,
                    night_start,
                    night_end,
                    Local::now().time(),
                ));
                ui.set_settings_save_status(
                    if save_succeeded {
                        "SAVED"
                    } else {
                        "SAVE FAILED"
                    }
                    .into(),
                );
                if reconnect_required {
                    ui.set_google_status("RECONNECT TO APPLY SETTINGS".into());
                }
            }
        }
    });

    ui.on_clock_face_changed({
        let weak = ui.as_weak();
        let store = store.clone();
        move |face: slint::SharedString| {
            let face = face.as_str();
            if !CLOCK_FACES.contains(&face) {
                tracing::error!("ignoring unknown clock face selection {face:?}");
                if let Some(ui) = weak.upgrade() {
                    ui.set_settings_save_status("SAVE FAILED".into());
                }
                return;
            }
            match store.set_setting("clock_face", face) {
                Ok(()) => {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_clock_face(face.into());
                        ui.set_settings_save_status("SAVED".into());
                    }
                }
                Err(e) => {
                    tracing::warn!("saving clock face failed: {e}");
                    if let Some(ui) = weak.upgrade() {
                        ui.set_settings_save_status("SAVE FAILED".into());
                    }
                }
            }
        }
    });

    {
        let weak = ui.as_weak();
        let store = store.clone();
        // CLOSE in the header (after its confirm step). Leaving the event loop
        // ends `ui.run()`, so the idle inhibit and any sound are released normally.
        ui.on_quit(|| {
            if let Err(e) = slint::quit_event_loop() {
                tracing::error!("quit failed: {e}");
            }
        });
        ui.on_toggle_theme(move || {
            let Some(ui) = weak.upgrade() else { return };
            let theme = ui.global::<Theme>();
            let dark = !theme.get_dark();
            theme.set_dark(dark);
            if let Err(e) = store.set_setting("theme", if dark { "dark" } else { "light" }) {
                tracing::warn!("saving theme failed: {e}");
            }
        });
    }

    let night_timer = Timer::default();
    {
        let weak = ui.as_weak();
        night_timer.start(TimerMode::Repeated, Duration::from_secs(30), move || {
            let Some(ui) = weak.upgrade() else { return };
            let start = ui.get_night_start();
            let end = ui.get_night_end();
            ui.set_night_mode(night::is_night(
                ui.get_night_enabled(),
                start.as_str(),
                end.as_str(),
                Local::now().time(),
            ));
        });
    }

    // 4 Hz tick: clock text, idle check, timer takeover
    let tick = Timer::default();
    {
        let weak = ui.as_weak();
        let last = last_activity.clone();
        // The screen at the last tick, to notice the screensaver closing.
        let was_idle = Cell::new(ui.get_screen() == Screen::Idle);
        tick.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let Some(ui) = weak.upgrade() else { return };
            let now = Local::now();
            let h12 = match now.hour() % 12 {
                0 => 12,
                h => h,
            };
            ui.set_clock_hour(h12 as i32);
            ui.set_clock_minute(now.minute() as i32);
            ui.set_clock_second(now.second() as i32);
            let spoken = spoken_time(now.hour(), now.minute(), now.second());
            ui.set_spoken_hour(spoken.hour.into());
            ui.set_spoken_minute(spoken.minute.into());
            ui.set_spoken_second(spoken.second.into());
            ui.set_ampm(if now.hour() >= 12 { "PM" } else { "AM" }.into());
            ui.set_date_label(
                now.format("%A, %-d %B %Y")
                    .to_string()
                    .to_uppercase()
                    .into(),
            );
            ui.set_date_short(now.format("%a, %-d %b").to_string().to_uppercase().into());
            ui.set_week_label(format!("WEEK {}", now.iso_week().week()).into());
            ui.set_day_progress(now.num_seconds_from_midnight() as f32 / 86_400.0);
            dash.tick(&ui);
            google.tick(&ui, &dash);
            leaf.tick(&ui);
            ringer.tick(&ui);
            weather.tick(&ui);
            assistant.tick(&ui);
            if let Some(note) = weather.located.borrow_mut().take() {
                dash.notify(&ui, &note);
            }
            ui.set_info_strip(dash.info_strip().into());

            let (dx, dy) = DRIFT[(now.minute() as usize) % DRIFT.len()];
            ui.set_drift_x(dx);
            ui.set_drift_y(dy);

            let idle = ui.get_screen() == Screen::Idle;
            if was_idle.replace(idle) && ui.get_screen() == Screen::Dashboard {
                dash.dashboard_shown(&ui);
            }
            if ui.get_screen() == Screen::Dashboard && last.get().elapsed() >= idle_timeout {
                ui.set_screen(Screen::Idle);
            }
        });
    }

    let open_on = display::OpenOn::parse(
        store
            .get_setting("display_target")?
            .as_deref()
            .unwrap_or("auto"),
    );
    let layout_pref = Rc::new(Cell::new(display::LayoutPref::parse(
        store.get_setting("layout")?.as_deref().unwrap_or("auto"),
    )));
    let text_size = Rc::new(Cell::new(display::TextSize::parse(
        store
            .get_setting("text_size")?
            .as_deref()
            .unwrap_or("normal"),
    )));
    let cli_layout = display::parse_layout(&args);
    let cli_monitor = display::parse_monitor(&args);
    let on_deck_panel = Rc::new(Cell::new(false));

    let apply_layout = {
        let layout_pref = layout_pref.clone();
        let text_size = text_size.clone();
        let on_deck_panel = on_deck_panel.clone();
        move |ui: &AppWindow| {
            let eff = cli_layout.unwrap_or(layout_pref.get());
            let deck = match eff {
                display::LayoutPref::Auto => on_deck_panel.get(),
                display::LayoutPref::Deck => true,
                display::LayoutPref::Desk => false,
            };
            let theme = ui.global::<Theme>();
            theme.set_deck(deck);
            theme.set_text_scale(text_size.get().scale());
            ui.invoke_update_unit();
        }
    };

    {
        let dg = ui.global::<Display>();
        dg.set_open_on(open_on.as_str().into());
        dg.set_layout(layout_pref.get().as_str().into());
        dg.set_text_size(text_size.get().as_str().into());
    }
    apply_layout(&ui);

    {
        let weak = ui.as_weak();
        let store = store.clone();
        let layout_pref = layout_pref.clone();
        let text_size = text_size.clone();
        let on_deck_panel = on_deck_panel.clone();
        let apply_layout = apply_layout.clone();
        let cli_monitor = cli_monitor.clone();
        ui.global::<Display>().on_save(move || {
            let Some(ui) = weak.upgrade() else { return };
            let dg = ui.global::<Display>();
            let new_open_on = display::OpenOn::parse(dg.get_open_on().as_str());
            let new_layout = display::LayoutPref::parse(dg.get_layout().as_str());
            let new_text = display::TextSize::parse(dg.get_text_size().as_str());
            for (k, v) in [
                ("display_target", new_open_on.as_str()),
                ("layout", new_layout.as_str()),
                ("text_size", new_text.as_str()),
            ] {
                if let Err(e) = store.set_setting(k, v) {
                    tracing::warn!(setting = k, "saving display setting failed: {e}");
                }
            }
            layout_pref.set(new_layout);
            text_size.set(new_text);
            apply_layout(&ui);

            if !windowed {
                let w2 = ui.as_weak();
                let odp = on_deck_panel.clone();
                let al = apply_layout.clone();
                display::go_fullscreen(
                    &ui,
                    cli_monitor.clone(),
                    new_open_on,
                    false,
                    move |is_deck, placed_deck| {
                        odp.set(placed_deck);
                        if let Some(ui) = w2.upgrade() {
                            let status = if !is_deck {
                                "NOT A STEAM DECK"
                            } else if placed_deck {
                                "STEAM DECK DETECTED · ON ITS SCREEN"
                            } else {
                                "STEAM DECK DETECTED · ON THE MAIN SCREEN"
                            };
                            ui.global::<Display>().set_status(status.into());
                            al(&ui);
                        }
                    },
                );
            }
        });
    }

    if windowed {
        if let Some((w, h)) = display::parse_size(&args) {
            ui.window().set_size(slint::LogicalSize::new(w, h));
        }
    }
    {
        let weak = ui.as_weak();
        let odp = on_deck_panel.clone();
        let al = apply_layout.clone();
        display::go_fullscreen(
            &ui,
            cli_monitor,
            open_on,
            windowed,
            move |is_deck, placed_deck| {
                odp.set(placed_deck);
                if let Some(ui) = weak.upgrade() {
                    let status = if !is_deck {
                        "NOT A STEAM DECK"
                    } else if placed_deck {
                        "STEAM DECK DETECTED · ON ITS SCREEN"
                    } else {
                        "STEAM DECK DETECTED · ON THE MAIN SCREEN"
                    };
                    ui.global::<Display>().set_status(status.into());
                    al(&ui);
                }
            },
        );
    }
    ui.run()?;
    Ok(())
}

/// The saved clock face, or the default. A face removed in the Deck redesign is replaced
/// with the default in the database too, so this is logged once.
/// Settings → AI & Models status for the cloud model (ANTHROPIC or GEMINI).
fn cloud_status(provider: &str, api_key: &str) -> &'static str {
    let provider = provider.trim();
    if !(provider.eq_ignore_ascii_case("ANTHROPIC") || provider.eq_ignore_ascii_case("GEMINI")) {
        "PROVIDER NOT SUPPORTED"
    } else if api_key.trim().is_empty() {
        "NOT SET UP"
    } else {
        "READY"
    }
}

fn load_clock_face(store: &Store) -> anyhow::Result<String> {
    let saved = store.get_setting("clock_face")?;
    match saved.as_deref() {
        Some(face) if CLOCK_FACES.contains(&face) => Ok(face.to_string()),
        None => Ok(DEFAULT_CLOCK_FACE.to_string()),
        Some(old) => {
            if OLD_CLOCK_FACES.contains(&old) {
                tracing::info!("clock face {old:?} was retired; switching to {DEFAULT_CLOCK_FACE}");
            } else {
                tracing::warn!("unknown saved clock face {old:?}; using {DEFAULT_CLOCK_FACE}");
            }
            if let Err(e) = store.set_setting("clock_face", DEFAULT_CLOCK_FACE) {
                tracing::warn!("saving clock face failed: {e}");
            }
            Ok(DEFAULT_CLOCK_FACE.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_clock_face_opens_on_tide_and_is_rewritten() {
        let store = Store::open_in_memory().unwrap();
        store.set_setting("clock_face", "tape").unwrap();
        assert_eq!(load_clock_face(&store).unwrap(), "tide");
        assert_eq!(
            store.get_setting("clock_face").unwrap().as_deref(),
            Some("tide")
        );
    }

    #[test]
    fn current_clock_face_and_default_load() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(load_clock_face(&store).unwrap(), "tide");
        store.set_setting("clock_face", "spoken").unwrap();
        assert_eq!(load_clock_face(&store).unwrap(), "spoken");
    }

    #[test]
    fn repro_blank_settings() {
        use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
        use slint::platform::Platform;
        use std::rc::Rc;

        struct TestPlatform(Rc<MinimalSoftwareWindow>);
        impl Platform for TestPlatform {
            fn create_window_adapter(
                &self,
            ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
                Ok(self.0.clone())
            }
        }

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        window.set_size(slint::PhysicalSize::new(1920, 1080));
        let _ = slint::platform::set_platform(Box::new(TestPlatform(window.clone())));

        let ui = AppWindow::new().unwrap();
        let store = Rc::new(Store::open_in_memory().unwrap());
        let _voice = voice_ui::VoiceController::install(&ui, store).unwrap();
        ui.global::<Theme>().set_deck(false);
        ui.invoke_update_unit();

        let mut buf = vec![slint::Rgb8Pixel::default(); 1920 * 1080];
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buf, 1920);
        });

        window.set_size(slint::PhysicalSize::new(1920, 948));
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buf, 1920);
        });

        ui.set_screen(Screen::Settings);
        slint::platform::update_timers_and_animations();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buf[..1920 * 948], 1920);
        });

        use slint::Model;
        let bg = buf[1920 * 100];
        let diff_below = buf[1920 * 180..1920 * 948].iter().filter(|p| **p != bg).count();
        assert!(ui.global::<Voice>().get_voices().row_count() <= 8);
        assert!(diff_below > 1000, "settings below heading is blank! diff_below={diff_below}");
    }
}
