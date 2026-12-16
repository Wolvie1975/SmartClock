//! Timer takeover and the Leaf charging notice (DEVELOPMENT.md section 7).
//!
//! Each tick decides which overlay is up, fills the `Ring` global and drives the sound.
//! Among timers, the one closest to finishing wins.

use crate::dashboard::DashController;
use crate::leaf_task::LeafController;
use crate::sound::{Pattern, Sound};
use crate::{AppWindow, Leaf, Overlay, Ring};
use chrono::{Local, Timelike, Utc};
use clock_core::Store;
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

/// A timer takes over the screen for its last 10 seconds.
const TAKEOVER: Duration = Duration::from_secs(10);

struct Prefs {
    autostop: Duration,
    volume: f32,
}

pub struct Ringer {
    store: Rc<Store>,
    dash: Rc<DashController>,
    leaf: Rc<LeafController>,
    sound: RefCell<Sound>,
    timer_id: Cell<Option<i64>>,
}

impl Ringer {
    pub fn install(
        ui: &AppWindow,
        store: Rc<Store>,
        dash: Rc<DashController>,
        leaf: Rc<LeafController>,
    ) -> Rc<Self> {
        let this = Rc::new(Self {
            store,
            dash,
            leaf,
            sound: RefCell::new(Sound::new()),
            timer_id: Cell::new(None),
        });
        let ring = ui.global::<Ring>();

        macro_rules! handler {
            ($on:ident, |$r:ident, $ui:ident| $body:block) => {{
                let r = this.clone();
                let weak = ui.as_weak();
                ring.$on(move || {
                    let Some($ui) = weak.upgrade() else { return };
                    let $r = &r;
                    let run = || -> anyhow::Result<()> {
                        $body;
                        Ok(())
                    };
                    if let Err(e) = run() {
                        tracing::error!("{e:#}");
                    }
                    $r.dash.refresh(&$ui);
                    $r.tick(&$ui);
                });
            }};
        }

        handler!(on_timer_add_minute, |r, ui| {
            if let Some(id) = r.timer_id.get() {
                r.store
                    .add_timer_time(id, Duration::from_secs(60), Utc::now())?;
            }
        });
        handler!(on_timer_stop, |r, ui| {
            if let Some(id) = r.timer_id.get() {
                r.store.delete_timer(id)?;
            }
        });
        handler!(on_timer_dismiss, |r, ui| {
            if let Some(id) = r.timer_id.get() {
                r.store.delete_timer(id)?;
            }
        });
        handler!(on_timer_restart, |r, ui| {
            if let Some(id) = r.timer_id.get() {
                r.store.restart_timer(id, Utc::now())?;
            }
        });
        this
    }

    fn prefs(&self) -> anyhow::Result<Prefs> {
        Ok(Prefs {
            autostop: Duration::from_secs(60 * self.store.setting_or("autostop_min", 10u64)?),
            volume: self.store.setting_or("volume", 80u32)?.min(100) as f32 / 100.0,
        })
    }

    pub fn tick(&self, ui: &AppWindow) {
        if let Err(e) = self.try_tick(ui) {
            tracing::error!("ringing tick failed: {e:#}");
        }
    }

    fn try_tick(&self, ui: &AppWindow) -> anyhow::Result<()> {
        let utc = Utc::now();
        let local = utc.with_timezone(&Local);
        let prefs = self.prefs()?;
        let ring = ui.global::<Ring>();

        // Timer closest to finishing, within its last 10 s (or already finished).
        let timers = self.store.timers()?;
        let timer = timers
            .iter()
            .filter(|t| !t.is_paused() && t.remaining(utc) <= TAKEOVER)
            .min_by_key(|t| t.ends_utc);
        self.timer_id.set(timer.map(|t| t.id));

        // Which overlay, and what it shows.
        ring.set_pulse(local.second().is_multiple_of(2));

        let mut sound: Option<(Pattern, f32)> = None;
        if let Some(t) = timer {
            ui.set_overlay(Overlay::Timer);
            let left = t.remaining(utc);
            let secs = left.as_secs() + u64::from(left.subsec_nanos() > 0); // round up
            ring.set_timer_name(t.name.to_uppercase().into());
            ring.set_timer_count(secs.to_string().into());
            ring.set_timer_blocks(secs.min(10) as i32);
            ring.set_timer_up(t.is_finished(utc));
            let over_for = t.ends_utc.map(|e| utc - e).unwrap_or_default();
            if t.is_finished(utc) && over_for.to_std().unwrap_or_default() < prefs.autostop {
                sound = Some((Pattern::Timer, prefs.volume));
            }
        } else if let Some(since) = self.leaf.takeover_since() {
            if since.elapsed() >= prefs.autostop {
                self.leaf.close_takeover();
                ui.set_overlay(Overlay::None);
            } else {
                ui.global::<Leaf>()
                    .set_autostop_min((prefs.autostop.as_secs() / 60).max(1) as i32);
                ui.set_overlay(Overlay::Leaf);
                sound = Some((Pattern::Chime, prefs.volume));
            }
        } else {
            ui.set_overlay(Overlay::None);
        }

        let mut s = self.sound.borrow_mut();
        match sound {
            Some((p, v)) => s.play(p, v),
            None => s.stop(),
        }
        Ok(())
    }
}
