//! Leaf charging controller (docs/LEAF-CHARGING-AGENT.md §5): polls My-Dashboard
//! on its own runtime, steps the alerts every second, and renders the `Leaf`
//! global. The done takeover's overlay and chime are driven by `Ringer`, which
//! asks `takeover_since()`.

use anyhow::{Context, Result};
use chrono::{DateTime, Local, Utc};
use clock_core::Store;
use slint::{ComponentHandle, SharedString};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::runtime::{Builder, Runtime};

use crate::email::{self, EmailConfig};
use crate::leaf::{
    self, AlertTracker, ChargeBand, ChargeEvent, ChargeInfo, ChargeSession, ChargeState, LeafAlert,
};
use crate::{secrets, AppWindow, Leaf};

const POLL_EVERY: Duration = Duration::from_secs(60);
const SHORT_NOTICE: Duration = Duration::from_secs(8);
/// How long a save result stays on the status line before the live status returns.
const SAVE_STATUS_FOR: Duration = Duration::from_secs(8);
const PASSWORD_KEY: &str = "smtp-password";
/// `--leaf-demo`: the fake session appears this long after startup, so the
/// `Started` notice fires (the view goes idle → charging).
const DEMO_DELAY: Duration = Duration::from_secs(5);

enum Event {
    Fetched {
        generation: u64,
        result: Result<ChargeInfo, String>,
    },
    PasswordLoaded(Result<Option<String>, String>),
    PasswordSaved(Result<(), String>),
    EmailSent {
        test: bool,
        result: Result<(), String>,
    },
}

pub struct LeafController {
    store: Rc<Store>,
    client: reqwest::Client,
    runtime: Runtime,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    state: RefCell<ChargeState>,
    alerts: RefCell<AlertTracker>,
    url: RefCell<String>,
    /// Bumped when the URL changes; older fetch results are dropped.
    generation: Cell<u64>,
    fetching: Cell<bool>,
    next_poll: Cell<Instant>,
    /// Wall-clock second of the last alert step.
    last_second: Cell<i64>,
    notice_until: Cell<Option<Instant>>,
    takeover: Cell<Option<Instant>>,
    email: RefCell<EmailConfig>,
    email_alerts: Cell<bool>,
    save_status: RefCell<Option<(String, Instant)>>,
    /// The last save's SQLite writes succeeded (the keyring result arrives later).
    settings_saved: Cell<bool>,
    /// `--leaf-demo`: a fake session instead of polling.
    demo: bool,
    demo_at: Cell<Option<Instant>>,
}

fn setting(store: &Store, key: &str, default: &str) -> String {
    match store.get_setting(key) {
        Ok(v) => v.unwrap_or_else(|| default.to_owned()),
        Err(e) => {
            tracing::warn!(setting = key, "loading Leaf setting failed: {e}");
            default.to_owned()
        }
    }
}

fn parse_port(port: &str) -> Option<u16> {
    port.trim().parse::<u16>().ok().filter(|p| *p >= 1)
}

/// "FAILED · SMTP SEND FAILED: …", kept short enough for one line.
fn failed(reason: &str) -> String {
    let reason: String = reason.chars().take(60).collect();
    format!("FAILED · {}", reason.to_uppercase())
}

/// `--leaf-demo`: plugged in 3 min ago at 34%, stop 6 min from now, target 85%,
/// cold band at 0.1 min per 1%. Runs Started → Soon → Done in about 6 minutes.
fn demo_session(now: DateTime<Utc>) -> ChargeEvent {
    ChargeEvent::Session {
        target_pct: 85,
        session: Some(ChargeSession {
            start_pct: 34,
            band: ChargeBand::Cold,
            minutes_per_pct: 0.1,
            plugged_in_at: now - chrono::Duration::minutes(3),
            stop_at: now + chrono::Duration::minutes(6),
        }),
    }
}

impl LeafController {
    pub fn install(ui: &AppWindow, store: Rc<Store>, demo: bool) -> Result<Rc<Self>> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("leaf")
            .enable_all()
            .build()
            .context("building Leaf runtime")?;
        let client = reqwest::Client::builder()
            .user_agent("smart-clock")
            .build()
            .context("building Leaf HTTP client")?;
        let (tx, rx) = mpsc::channel();

        let url = leaf::normalize_url(&setting(&store, "leaf_url", ""));
        let port = setting(&store, "smtp_port", &email::DEFAULT_PORT.to_string());
        let email = EmailConfig {
            smtp_host: setting(&store, "smtp_host", email::DEFAULT_HOST),
            smtp_port: parse_port(&port).unwrap_or(email::DEFAULT_PORT),
            username: setting(&store, "smtp_user", ""),
            password: String::new(), // loaded from the keyring below
            from: setting(&store, "email_from", ""),
            to: setting(&store, "email_to", ""),
        };
        let email_alerts = setting(&store, "leaf_email_alerts", "true") != "false";

        let g = ui.global::<Leaf>();
        g.set_url(url.as_str().into());
        g.set_smtp_host(email.smtp_host.as_str().into());
        g.set_smtp_port(port.as_str().into());
        g.set_smtp_user(email.username.as_str().into());
        g.set_email_from(email.from.as_str().into());
        g.set_email_to(email.to.as_str().into());
        g.set_email_alerts(email_alerts);

        let now = Instant::now();
        let this = Rc::new(Self {
            store,
            client,
            runtime,
            tx,
            rx,
            state: RefCell::new(ChargeState::default()),
            alerts: RefCell::new(AlertTracker::default()),
            url: RefCell::new(url),
            generation: Cell::new(0),
            fetching: Cell::new(false),
            next_poll: Cell::new(now),
            last_second: Cell::new(0),
            notice_until: Cell::new(None),
            takeover: Cell::new(None),
            email: RefCell::new(email),
            email_alerts: Cell::new(email_alerts),
            save_status: RefCell::new(None),
            settings_saved: Cell::new(true),
            demo,
            demo_at: Cell::new(None),
        });

        if demo {
            tracing::info!("Leaf demo: a fake session starts in 5 s; polling is off");
            this.state.borrow_mut().apply(
                ChargeEvent::Session {
                    target_pct: 85,
                    session: None,
                },
                Utc::now(),
            );
            this.demo_at.set(Some(now + DEMO_DELAY));
        }

        let tx = this.tx.clone();
        this.runtime.spawn(async move {
            let result = secrets::get(PASSWORD_KEY)
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::PasswordLoaded(result));
        });

        this.wire(ui);
        this.render(ui, Utc::now());
        Ok(this)
    }

    fn wire(self: &Rc<Self>, ui: &AppWindow) {
        let g = ui.global::<Leaf>();
        g.on_charger_off({
            let this = self.clone();
            let weak = ui.as_weak();
            move || {
                this.close_takeover();
                this.state.borrow_mut().dismiss();
                if let Some(ui) = weak.upgrade() {
                    this.render(&ui, Utc::now());
                }
            }
        });
        g.on_notice_close({
            let this = self.clone();
            let weak = ui.as_weak();
            move || {
                this.notice_until.set(None);
                if let Some(ui) = weak.upgrade() {
                    ui.global::<Leaf>().set_notice(SharedString::new());
                }
            }
        });
        g.on_save_settings({
            let this = self.clone();
            let weak = ui.as_weak();
            move || {
                if let Some(ui) = weak.upgrade() {
                    this.save_settings(&ui);
                }
            }
        });
        g.on_send_test_email({
            let this = self.clone();
            let weak = ui.as_weak();
            move || {
                if let Some(ui) = weak.upgrade() {
                    this.send_test_email(&ui);
                }
            }
        });
    }

    /// `Some` while the done takeover is up (Ringer shows it and plays the chime).
    pub fn takeover_since(&self) -> Option<Instant> {
        self.takeover.get()
    }

    pub fn close_takeover(&self) {
        self.takeover.set(None);
    }

    pub fn tick(&self, ui: &AppWindow) {
        let utc = Utc::now();
        let mut changed = false;

        // 1. Results from the runtime.
        while let Ok(event) = self.rx.try_recv() {
            changed |= self.handle(ui, event, utc);
        }

        let now = Instant::now();
        if let Some(at) = self.demo_at.get() {
            if now >= at {
                self.demo_at.set(None);
                self.state.borrow_mut().apply(demo_session(utc), utc);
                changed = true;
            }
        }

        // 2. Poll when due. The demo feeds the state itself and never polls.
        let url = self.url.borrow().clone();
        if !self.demo && !url.is_empty() && !self.fetching.get() && now >= self.next_poll.get() {
            self.next_poll.set(now + POLL_EVERY);
            self.fetching.set(true);
            self.start_fetch(url);
        }

        // 3. Once per wall-clock second: alerts, notice expiry, render.
        let second = utc.timestamp();
        if second != self.last_second.get() {
            self.last_second.set(second);
            let alerts = self.alerts.borrow_mut().step(&self.state.borrow(), utc);
            for alert in alerts {
                self.on_alert(ui, &alert);
            }
            if self.notice_until.get().is_some_and(|until| now >= until) {
                self.notice_until.set(None);
                ui.global::<Leaf>().set_notice(SharedString::new());
            }
            changed = true;
        }
        if changed {
            self.render(ui, utc);
        }
    }

    /// Applies one runtime result. Returns whether the view may have changed.
    fn handle(&self, ui: &AppWindow, event: Event, utc: DateTime<Utc>) -> bool {
        let g = ui.global::<Leaf>();
        match event {
            Event::Fetched { generation, result } => {
                if generation != self.generation.get() {
                    return false; // from before the URL changed
                }
                self.fetching.set(false);
                let ev = match result {
                    Ok(info) => ChargeEvent::Session {
                        target_pct: info.target_pct,
                        session: info.session,
                    },
                    Err(e) => {
                        tracing::warn!("My-Dashboard poll failed: {e}");
                        ChargeEvent::Error(e)
                    }
                };
                self.state.borrow_mut().apply(ev, utc);
                true
            }
            Event::PasswordLoaded(Ok(password)) => {
                let password = password.unwrap_or_default();
                g.set_smtp_password(password.as_str().into());
                self.email.borrow_mut().password = password;
                false
            }
            Event::PasswordLoaded(Err(e)) => {
                tracing::warn!("loading the SMTP password from the keyring failed: {e}");
                false
            }
            Event::PasswordSaved(result) => {
                let text = match result {
                    Ok(()) if !self.settings_saved.get() => "SAVE FAILED".to_owned(),
                    Ok(()) => "SAVED".to_owned(),
                    Err(e) => {
                        tracing::warn!("saving the SMTP password to the keyring failed: {e}");
                        "SAVE FAILED · KEYRING".to_owned()
                    }
                };
                self.show_save_status(text);
                true
            }
            Event::EmailSent { test: true, result } => {
                g.set_email_status(
                    match result {
                        Ok(()) => "SENT".to_owned(),
                        Err(e) => {
                            tracing::warn!("Leaf test email failed: {e}");
                            failed(&e)
                        }
                    }
                    .into(),
                );
                false
            }
            Event::EmailSent {
                test: false,
                result,
            } => {
                if let Err(e) = result {
                    tracing::warn!("Leaf alert email failed: {e}");
                    self.show_notice(ui, "COULDN'T SEND EMAIL", SHORT_NOTICE);
                }
                false
            }
        }
    }

    fn start_fetch(&self, url: String) {
        let client = self.client.clone();
        let tx = self.tx.clone();
        let generation = self.generation.get();
        self.runtime.spawn(async move {
            let result = leaf::fetch(&client, &url).await;
            let _ = tx.send(Event::Fetched { generation, result });
        });
    }

    fn on_alert(&self, ui: &AppWindow, alert: &LeafAlert) {
        tracing::info!(?alert, "Leaf alert");
        let (text, for_how_long) = leaf::alert_notice(alert, &Local);
        self.show_notice(ui, &text, for_how_long);
        if alert.takes_over() {
            self.takeover.set(Some(Instant::now()));
        }
        let cfg = self.email.borrow().clone();
        if !(alert.emails() && self.email_alerts.get() && cfg.is_configured()) {
            return;
        }
        if let Some((subject, body)) = leaf::alert_email(alert, &Local) {
            self.send_email(cfg, subject, body, false);
        }
    }

    fn send_email(&self, cfg: EmailConfig, subject: String, body: String, test: bool) {
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let result = email::send(&cfg, &subject, &body).await;
            let _ = tx.send(Event::EmailSent { test, result });
        });
    }

    /// The banner shows its own `LEAF` tag, so the message drops that prefix.
    fn show_notice(&self, ui: &AppWindow, text: &str, for_how_long: Duration) {
        let text = text.strip_prefix("LEAF ").unwrap_or(text);
        ui.global::<Leaf>().set_notice(text.into());
        self.notice_until.set(Some(Instant::now() + for_how_long));
    }

    fn show_save_status(&self, text: String) {
        *self.save_status.borrow_mut() = Some((text, Instant::now() + SAVE_STATUS_FOR));
    }

    /// The email settings as typed in Settings (not necessarily saved).
    fn typed_email(&self, ui: &AppWindow) -> Result<EmailConfig, &'static str> {
        let g = ui.global::<Leaf>();
        Ok(EmailConfig {
            smtp_host: g.get_smtp_host().trim().to_owned(),
            smtp_port: parse_port(&g.get_smtp_port()).ok_or("INVALID PORT")?,
            username: g.get_smtp_user().trim().to_owned(),
            password: g.get_smtp_password().to_string(),
            from: g.get_email_from().trim().to_owned(),
            to: g.get_email_to().trim().to_owned(),
        })
    }

    fn save_settings(&self, ui: &AppWindow) {
        let g = ui.global::<Leaf>();
        let cfg = match self.typed_email(ui) {
            Ok(cfg) => cfg,
            Err(msg) => {
                self.show_save_status(msg.to_owned());
                self.render(ui, Utc::now());
                return;
            }
        };
        let url = leaf::normalize_url(&g.get_url());
        let alerts = g.get_email_alerts();
        let port = cfg.smtp_port.to_string();
        let mut ok = true;
        for (key, value) in [
            ("leaf_url", url.as_str()),
            ("smtp_host", cfg.smtp_host.as_str()),
            ("smtp_port", port.as_str()),
            ("smtp_user", cfg.username.as_str()),
            ("email_from", cfg.from.as_str()),
            ("email_to", cfg.to.as_str()),
            ("leaf_email_alerts", if alerts { "true" } else { "false" }),
        ] {
            if let Err(e) = self.store.set_setting(key, value) {
                tracing::warn!(setting = key, "saving Leaf setting failed: {e}");
                ok = false;
            }
        }
        g.set_url(url.as_str().into());
        g.set_smtp_port(port.as_str().into());

        // The keyring write can block, so it runs on the Leaf runtime.
        let password = cfg.password.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let result = secrets::set(PASSWORD_KEY, Some(password.as_str()))
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(Event::PasswordSaved(result));
        });
        *self.email.borrow_mut() = cfg;
        self.email_alerts.set(alerts);
        self.settings_saved.set(ok);
        self.show_save_status(if ok { "SAVING…" } else { "SAVE FAILED" }.to_owned());

        if *self.url.borrow() != url {
            *self.url.borrow_mut() = url.clone();
            self.generation.set(self.generation.get() + 1);
            self.fetching.set(false);
            if url.is_empty() {
                self.state.borrow_mut().apply(ChargeEvent::Off, Utc::now());
            } else {
                self.next_poll.set(Instant::now());
            }
        }
        self.render(ui, Utc::now());
    }

    fn send_test_email(&self, ui: &AppWindow) {
        let g = ui.global::<Leaf>();
        let cfg = match self.typed_email(ui) {
            Ok(cfg) => cfg,
            Err(msg) => {
                g.set_email_status(failed(msg).into());
                return;
            }
        };
        if !cfg.is_configured() {
            g.set_email_status("FAILED · FILL IN HOST, USERNAME, PASSWORD AND TO".into());
            return;
        }
        g.set_email_status("SENDING…".into());
        self.send_email(
            cfg,
            email::TEST_SUBJECT.to_owned(),
            email::TEST_BODY.to_owned(),
            true,
        );
    }

    fn render(&self, ui: &AppWindow, now: DateTime<Utc>) {
        let d = leaf::display(&self.state.borrow(), now, &Local);
        let g = ui.global::<Leaf>();
        g.set_active(matches!(d.state, "charging" | "done"));
        g.set_state(d.state.into());
        g.set_start(d.start);
        g.set_now(d.now);
        g.set_target(d.target);
        g.set_pct(d.pct.into());
        g.set_pct_sub(d.pct_sub.into());
        g.set_badge(d.badge.into());
        g.set_headline(d.headline.into());
        g.set_line2(d.line2.into());
        g.set_line3(d.line3.into());
        g.set_footer(d.footer.into());
        g.set_warning(d.warning.into());
        g.set_strip_pct(d.strip_pct.into());
        g.set_strip_stop(d.strip_stop.into());
        g.set_strip_left(d.strip_left.into());
        g.set_stop_pos(d.stop_pos);
        g.set_stop_label(d.stop_label.into());
        g.set_stop_later(d.stop_later);
        g.set_takeover_pct(d.takeover_pct.into());
        g.set_takeover_detail(d.takeover_detail.into());

        let mut save_status = self.save_status.borrow_mut();
        if save_status
            .as_ref()
            .is_some_and(|(_, until)| Instant::now() >= *until)
        {
            *save_status = None;
        }
        let status = match save_status.as_ref() {
            Some((text, _)) => text.clone(),
            None if self.demo => format!("DEMO · {}", d.status),
            None => d.status,
        };
        g.set_status(status.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_must_be_1_to_65535() {
        assert_eq!(parse_port(" 587 "), Some(587));
        assert_eq!(parse_port("65535"), Some(65535));
        assert_eq!(parse_port("0"), None);
        assert_eq!(parse_port("65536"), None);
        assert_eq!(parse_port("smtp"), None);
    }

    #[test]
    fn failure_text_is_short_and_uppercase() {
        let text = failed(&"x".repeat(200));
        assert!(text.starts_with("FAILED · XXX"));
        assert_eq!(text.chars().count(), "FAILED · ".chars().count() + 60);
    }
}
