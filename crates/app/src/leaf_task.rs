use crate::email::{self, SmtpConfig};
use crate::leaf::{
    self, AlertTracker, ChargeBand, ChargeEvent, ChargeSession, ChargeState, LeafDisplay,
};
use crate::{AppWindow, Leaf};
use anyhow::Result;
use chrono::{Duration as ChronoDuration, Local, Utc};
use clock_core::Store;
use reqwest::Client;
use slint::ComponentHandle;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};
use tokio::runtime::{Builder, Runtime};

const POLL_INTERVAL: Duration = Duration::from_secs(60);
const DEFAULT_SMTP_HOST: &str = "smtp.gmail.com";
const DEFAULT_SMTP_PORT: &str = "587";

enum Event {
    Fetch {
        generation: u64,
        res: std::result::Result<leaf::ChargeInfo, String>,
    },
    Email {
        is_test: bool,
        res: std::result::Result<(), String>,
    },
}

pub struct LeafController {
    store: Rc<Store>,
    client: Client,
    runtime: Runtime,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    demo: bool,
    demo_seeded: Cell<bool>,
    url: RefCell<String>,
    generation: Cell<u64>,
    fetching: Cell<bool>,
    next_poll: Cell<Instant>,
    last_sec: Cell<i64>,
    state: RefCell<ChargeState>,
    tracker: RefCell<AlertTracker>,
    smtp: RefCell<SmtpConfig>,
    takeover_since: Cell<Option<Instant>>,
    notice_until: Cell<Option<Instant>>,
}

impl LeafController {
    pub fn install(ui: &AppWindow, store: Rc<Store>, demo: bool) -> Result<Rc<Self>> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("leaf")
            .enable_all()
            .build()?;
        let client = Client::builder().build()?;
        let (tx, rx) = mpsc::channel();

        // config.toml wins over the saved link.
        let url = match crate::config::load().leaf_url {
            Some(url) => url,
            None => store.get_setting("leaf_url")?.unwrap_or_default(),
        };
        let smtp_host = store
            .get_setting("smtp_host")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_SMTP_HOST.to_string());
        let smtp_port_str = store
            .get_setting("smtp_port")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_SMTP_PORT.to_string());
        let smtp_port = smtp_port_str.parse::<u16>().unwrap_or(587);
        let smtp_user = store.get_setting("smtp_user")?.unwrap_or_default();
        let email_from = store.get_setting("email_from")?.unwrap_or_default();
        let email_to = store.get_setting("email_to")?.unwrap_or_default();
        let alerts_enabled = store
            .get_setting("leaf_email_alerts")?
            .map(|v| v != "false")
            .unwrap_or(true);
        let smtp_password = match crate::secrets::get_blocking("smtp-password") {
            Ok(Some(pw)) => pw,
            Ok(None) => String::new(),
            Err(e) => {
                tracing::warn!("loading SMTP password from keyring failed: {e:#}");
                String::new()
            }
        };

        let g = ui.global::<Leaf>();
        g.set_url(url.clone().into());
        g.set_smtp_host(smtp_host.clone().into());
        g.set_smtp_port(smtp_port_str.into());
        g.set_smtp_user(smtp_user.clone().into());
        g.set_smtp_password(smtp_password.clone().into());
        g.set_email_from(email_from.clone().into());
        g.set_email_to(email_to.clone().into());
        g.set_email_alerts(alerts_enabled);

        let mut state = ChargeState::default();
        if demo {
            state.apply(
                ChargeEvent::Session {
                    target_pct: 85,
                    session: None,
                },
                Utc::now(),
            );
        }

        let this = Rc::new(Self {
            store,
            client,
            runtime,
            tx,
            rx,
            demo,
            demo_seeded: Cell::new(false),
            url: RefCell::new(url.trim().trim_end_matches('/').to_string()),
            generation: Cell::new(1),
            fetching: Cell::new(false),
            next_poll: Cell::new(Instant::now()),
            last_sec: Cell::new(0),
            state: RefCell::new(state),
            tracker: RefCell::new(AlertTracker::default()),
            smtp: RefCell::new(SmtpConfig {
                host: smtp_host,
                port: smtp_port,
                user: smtp_user,
                password: smtp_password,
                from: email_from,
                to: email_to,
                alerts_enabled,
            }),
            takeover_since: Cell::new(None),
            notice_until: Cell::new(None),
        });

        this.render(ui);

        // Wire callbacks
        let weak = ui.as_weak();
        let c = this.clone();
        ui.global::<Leaf>().on_charger_off(move || {
            c.close_takeover();
        });

        let c = this.clone();
        let w = weak.clone();
        ui.global::<Leaf>().on_notice_close(move || {
            c.notice_until.set(None);
            if let Some(ui) = w.upgrade() {
                ui.global::<Leaf>().set_notice("".into());
            }
        });

        let c = this.clone();
        let w = weak.clone();
        ui.global::<Leaf>().on_save_settings(move || {
            let Some(ui) = w.upgrade() else { return };
            c.save_settings(&ui);
        });

        let c = this.clone();
        let w = weak;
        ui.global::<Leaf>().on_send_test_email(move || {
            let Some(ui) = w.upgrade() else { return };
            c.send_test_email(&ui);
        });

        Ok(this)
    }

    pub fn takeover_since(&self) -> Option<Instant> {
        self.takeover_since.get()
    }

    pub fn close_takeover(&self) {
        self.takeover_since.set(None);
    }

    fn save_settings(&self, ui: &AppWindow) {
        let g = ui.global::<Leaf>();
        let port_raw = g.get_smtp_port();
        let port: u16 = match port_raw.as_str().trim().parse::<u16>() {
            Ok(p) if p >= 1 => p,
            _ => {
                g.set_status("INVALID PORT".into());
                return;
            }
        };

        let url = g
            .get_url()
            .as_str()
            .trim()
            .trim_end_matches('/')
            .to_string();
        // A link from config.toml stays there: don't save a copy.
        let from_file = crate::config::load().leaf_url.is_some();
        let host = g.get_smtp_host().as_str().trim().to_string();
        let user = g.get_smtp_user().as_str().trim().to_string();
        let password = g.get_smtp_password().to_string();
        let from = g.get_email_from().as_str().trim().to_string();
        let to = g.get_email_to().as_str().trim().to_string();
        let alerts_enabled = g.get_email_alerts();

        for (k, v) in [
            ("leaf_url", url.as_str()),
            ("smtp_host", host.as_str()),
            ("smtp_port", &port.to_string()),
            ("smtp_user", user.as_str()),
            ("email_from", from.as_str()),
            ("email_to", to.as_str()),
            (
                "leaf_email_alerts",
                if alerts_enabled { "true" } else { "false" },
            ),
        ] {
            if from_file && k == "leaf_url" {
                continue;
            }
            if let Err(e) = self.store.set_setting(k, v) {
                tracing::warn!(setting = k, "saving Leaf setting failed: {e}");
            }
        }
        if let Err(e) = crate::secrets::set_blocking(
            "smtp-password",
            (!password.is_empty()).then_some(password.as_str()),
        ) {
            tracing::warn!("saving SMTP password to keyring failed: {e:#}");
        }

        *self.smtp.borrow_mut() = SmtpConfig {
            host,
            port,
            user,
            password,
            from,
            to,
            alerts_enabled,
        };

        let url_changed = *self.url.borrow() != url;
        *self.url.borrow_mut() = url.clone();
        if url_changed {
            self.generation.set(self.generation.get() + 1);
            self.fetching.set(false);
            if url.is_empty() {
                self.state.borrow_mut().apply(ChargeEvent::Off, Utc::now());
                self.takeover_since.set(None);
                self.render(ui);
            } else {
                self.next_poll.set(Instant::now());
            }
        }
    }

    fn send_test_email(&self, ui: &AppWindow) {
        let g = ui.global::<Leaf>();
        let port: u16 = match g.get_smtp_port().as_str().trim().parse::<u16>() {
            Ok(p) if p >= 1 => p,
            _ => {
                g.set_email_status("FAILED · INVALID PORT".into());
                return;
            }
        };
        let cfg = SmtpConfig {
            host: g.get_smtp_host().as_str().trim().to_string(),
            port,
            user: g.get_smtp_user().as_str().trim().to_string(),
            password: g.get_smtp_password().to_string(),
            from: g.get_email_from().as_str().trim().to_string(),
            to: g.get_email_to().as_str().trim().to_string(),
            alerts_enabled: true,
        };
        if !cfg.has_transport() {
            g.set_email_status("FAILED · NOT SET UP".into());
            return;
        }
        g.set_email_status("SENDING…".into());
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let res = email::send(
                &cfg,
                "Smart Clock test email",
                "Leaf alerts (5 minutes left, charge done) will arrive like this.\n\n— Smart Clock",
            )
            .await;
            let _ = tx.send(Event::Email { is_test: true, res });
        });
    }

    pub fn tick(&self, ui: &AppWindow) {
        let now_utc = Utc::now();
        let now_inst = Instant::now();

        // 1. Drain events
        let mut should_render = false;
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                Event::Fetch { generation, res } => {
                    if generation != self.generation.get() {
                        continue;
                    }
                    self.fetching.set(false);
                    let mut state = self.state.borrow_mut();
                    match res {
                        Ok(info) => state.apply(
                            ChargeEvent::Session {
                                target_pct: info.target_pct,
                                session: info.session,
                            },
                            now_utc,
                        ),
                        Err(e) => state.apply(ChargeEvent::Error(e), now_utc),
                    }
                    should_render = true;
                }
                Event::Email { is_test, res } => {
                    if is_test {
                        let status = match res {
                            Ok(()) => "SENT".to_string(),
                            Err(e) => format!("FAILED · {e}"),
                        };
                        ui.global::<Leaf>().set_email_status(status.into());
                    } else if let Err(e) = res {
                        tracing::warn!("Leaf alert email failed: {e}");
                        self.show_notice(ui, "COULDN'T SEND EMAIL", 8);
                    }
                }
            }
        }
        if should_render {
            self.render(ui);
        }

        // 2. Poll if due (unless in demo mode)
        if !self.demo {
            let url = self.url.borrow().clone();
            if !url.is_empty() && !self.fetching.get() && now_inst >= self.next_poll.get() {
                self.fetching.set(true);
                self.next_poll.set(now_inst + POLL_INTERVAL);
                let tx = self.tx.clone();
                let client = self.client.clone();
                let generation = self.generation.get();
                self.runtime.spawn(async move {
                    let res = leaf::fetch(&client, &url).await;
                    let _ = tx.send(Event::Fetch { generation, res });
                });
            }
        }

        // 3. Once per wall-clock second: step alerts, re-render, expire notice
        let sec = now_utc.timestamp();
        if sec != self.last_sec.get() {
            self.last_sec.set(sec);

            if self.demo && !self.demo_seeded.get() {
                self.demo_seeded.set(true);
                let session = ChargeSession {
                    start_pct: 34,
                    band: ChargeBand::Cold,
                    minutes_per_pct: 0.1,
                    plugged_in_at: now_utc - ChronoDuration::minutes(3),
                    needed_pct: 51,
                    minutes: 9,
                    stop_at: now_utc + ChronoDuration::minutes(6),
                };
                self.state.borrow_mut().apply(
                    ChargeEvent::Session {
                        target_pct: 85,
                        session: Some(session),
                    },
                    now_utc,
                );
            }

            let alerts = {
                let state = self.state.borrow();
                self.tracker.borrow_mut().step(&state, now_utc, &Local)
            };
            for alert in alerts {
                let text = alert.notice.strip_prefix("LEAF ").unwrap_or(&alert.notice);
                self.show_notice(ui, text, alert.notice_secs);
                if alert.takeover {
                    self.takeover_since.set(Some(now_inst));
                }
                if let Some((subject, body)) = alert.email {
                    let cfg = self.smtp.borrow().clone();
                    if cfg.is_configured() {
                        let tx = self.tx.clone();
                        self.runtime.spawn(async move {
                            let res = email::send(&cfg, &subject, &body).await;
                            let _ = tx.send(Event::Email {
                                is_test: false,
                                res,
                            });
                        });
                    }
                }
            }

            self.render(ui);

            if let Some(until) = self.notice_until.get() {
                if now_inst >= until {
                    self.notice_until.set(None);
                    ui.global::<Leaf>().set_notice("".into());
                }
            }
        }
    }

    fn show_notice(&self, ui: &AppWindow, text: &str, secs: u64) {
        self.notice_until
            .set(Some(Instant::now() + Duration::from_secs(secs)));
        ui.global::<Leaf>().set_notice(text.into());
    }

    fn render(&self, ui: &AppWindow) {
        let d: LeafDisplay = leaf::display(&self.state.borrow(), Utc::now(), &Local);
        let g = ui.global::<Leaf>();
        g.set_active(d.active);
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
        g.set_takeover_pct(d.takeover_pct.into());
        g.set_takeover_detail(d.takeover_detail.into());
        g.set_status(d.status.into());
        g.set_updated(d.updated.into());
        g.set_range(d.range.into());
    }
}
