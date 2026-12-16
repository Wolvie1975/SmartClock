//! Dashboard glue: keeps the Slint `Dash` global in sync with the store and
//! handles the command bar, row buttons and UNDO.

use crate::{AlarmRow, AppWindow, Dash, Google, Marker, ReminderRow, TimerRow};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, Timelike, Utc};
use clock_core::actions::{self, day_word, Undo};
use clock_core::model::{
    countdown_label, days_label, duration_label, time12, Alarm, Reminder, Source, Timer,
};
use clock_core::{command, Store};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

type LocationHook = Box<dyn Fn(&str)>;
type AskHook = Box<dyn Fn(&AppWindow, &str)>;
type GoogleSyncHook = Box<dyn Fn()>;

pub struct DashController {
    store: Rc<Store>,
    timers: Rc<VecModel<TimerRow>>,
    alarms: Rc<VecModel<AlarmRow>>,
    reminders: Rc<VecModel<ReminderRow>>,
    markers: Rc<VecModel<Marker>>,
    undo: RefCell<Option<Undo>>,
    info_strip: RefCell<String>,
    last_minute: Cell<u32>,
    location_hook: RefCell<Option<LocationHook>>,
    ask_hook: RefCell<Option<AskHook>>,
    /// Reads a built-in command's result aloud when the request was spoken.
    speak_hook: RefCell<Option<AskHook>>,
    google_sync_hook: RefCell<Option<GoogleSyncHook>>,
    /// The Deck tab the user last tapped (`dash_tab`).
    last_tab: RefCell<String>,
}

fn now() -> (DateTime<Utc>, NaiveDateTime) {
    let utc = Utc::now();
    (utc, utc.with_timezone(&Local).naive_local())
}

fn day_fraction(t: NaiveDateTime) -> f32 {
    t.num_seconds_from_midnight() as f32 / 86_400.0
}

fn timer_row(t: &Timer, now: DateTime<Utc>) -> TimerRow {
    TimerRow {
        id: t.id as i32,
        name: t.name.as_str().into(),
        total: duration_label(t.total).into(),
        remaining: countdown_label(t.remaining(now)).into(),
        progress: t.progress(now),
        paused: t.is_paused(),
        finished: t.is_finished(now),
    }
}

impl DashController {
    pub fn install(ui: &AppWindow, store: Rc<Store>, on_activity: impl Fn() + 'static) -> Rc<Self> {
        let this = Rc::new(Self {
            store,
            timers: Rc::new(VecModel::default()),
            alarms: Rc::new(VecModel::default()),
            reminders: Rc::new(VecModel::default()),
            markers: Rc::new(VecModel::default()),
            undo: RefCell::new(None),
            info_strip: RefCell::new(String::new()),
            last_minute: Cell::new(u32::MAX),
            location_hook: RefCell::new(None),
            ask_hook: RefCell::new(None),
            speak_hook: RefCell::new(None),
            google_sync_hook: RefCell::new(None),
            last_tab: RefCell::new(String::new()),
        });
        let saved_tab = this.store.get_setting("dash_tab").ok().flatten();
        *this.last_tab.borrow_mut() = saved_tab
            .filter(|t| DASH_TABS.contains(&t.as_str()))
            .unwrap_or_else(|| DASH_TABS[0].to_string());

        let dash = ui.global::<Dash>();
        dash.on_tab_chosen({
            let c = this.clone();
            let weak = ui.as_weak();
            move |tab: SharedString| {
                if !DASH_TABS.contains(&tab.as_str()) {
                    return;
                }
                if let Some(ui) = weak.upgrade() {
                    ui.global::<Dash>().set_tab(tab.clone());
                }
                *c.last_tab.borrow_mut() = tab.to_string();
                if let Err(e) = c.store.set_setting("dash_tab", &tab) {
                    tracing::warn!("saving dash_tab failed: {e}");
                }
            }
        });
        dash.set_timers(ModelRc::from(this.timers.clone()));
        dash.set_alarms(ModelRc::from(this.alarms.clone()));
        dash.set_reminders(ModelRc::from(this.reminders.clone()));
        dash.set_markers(ModelRc::from(this.markers.clone()));
        dash.on_activity(on_activity);

        // Every handler: run the action, report errors in the command bar, refresh.
        macro_rules! handler {
            ($on:ident, |$c:ident, $ui:ident $(, $arg:ident : $ty:ty)*| $body:block) => {{
                let c = this.clone();
                let weak = ui.as_weak();
                dash.$on(move |$($arg: $ty),*| {
                    let Some($ui) = weak.upgrade() else { return };
                    let $c = &c;
                    let run = || -> anyhow::Result<()> { $body; Ok(()) };
                    let res = run();
                    if let Err(e) = res {
                        tracing::error!("{e:#}");
                        $c.show_result(&$ui, &format!("ERROR · {e}"), false, false);
                    }
                    $c.refresh(&$ui);
                });
            }};
        }

        handler!(on_submit, |c, ui, text: SharedString| {
            c.submit(&ui, &text)?
        });
        handler!(on_undo, |c, ui| {
            if let Some(u) = c.undo.borrow_mut().take() {
                actions::undo(&c.store, &u)?;
                c.request_google_sync();
                c.show_result(&ui, "UNDONE", false, false);
            }
        });
        handler!(on_timer_pause_toggle, |c, ui, id: i32| {
            let (utc, _) = now();
            if let Some(t) = c.store.timer(id.into())? {
                if t.is_paused() {
                    c.store.resume_timer(t.id, utc)?;
                } else {
                    c.store.pause_timer(t.id, utc)?;
                }
            }
        });
        handler!(on_timer_remove, |c, ui, id: i32| {
            if let Some(t) = c.store.delete_timer(id.into())? {
                let msg = format!("CANCELLED · {}", t.name.to_uppercase());
                c.offer_undo(&ui, &msg, Undo::RestoreTimers(vec![t]));
            }
        });
        handler!(on_alarm_toggle, |c, ui, id: i32| {
            let (_, local) = now();
            if let Some(a) = c.store.alarm(id.into())? {
                c.store.set_alarm_enabled(a.id, !a.enabled, local)?;
            }
        });
        handler!(on_alarm_remove, |c, ui, id: i32| {
            if let Some(a) = c.store.delete_alarm(id.into())? {
                let msg = format!("REMOVED · ALARM {}", time12(a.time_local));
                c.offer_undo(&ui, &msg, Undo::RestoreAlarm(a));
            }
        });
        handler!(on_reminder_toggle, |c, ui, id: i32| {
            let (utc, _) = now();
            if let Some(r) = c.store.reminder(id.into())? {
                c.store.set_reminder_done(r.id, !r.done, utc)?;
                c.request_google_sync();
            }
        });
        handler!(on_reminder_remove, |c, ui, id: i32| {
            if let Some(r) = c.store.delete_reminder(id.into())? {
                let msg = format!("REMOVED · {}", r.text.to_uppercase());
                c.offer_undo(&ui, &msg, Undo::RestoreReminder(r));
                c.request_google_sync();
            }
        });
        this.refresh(ui);
        this
    }

    /// "location Austin, TX" in the command bar calls this.
    pub fn set_location_hook(&self, hook: impl Fn(&str) + 'static) {
        *self.location_hook.borrow_mut() = Some(Box::new(hook));
    }

    /// Anything that isn't a clock command goes here (the assistant).
    pub fn set_ask_hook(&self, hook: impl Fn(&AppWindow, &str) + 'static) {
        *self.ask_hook.borrow_mut() = Some(Box::new(hook));
    }

    /// A clock command from the command bar was applied; this gets its summary.
    pub fn set_speak_hook(&self, hook: impl Fn(&AppWindow, &str) + 'static) {
        *self.speak_hook.borrow_mut() = Some(Box::new(hook));
    }

    pub fn set_google_sync_hook(&self, hook: impl Fn() + 'static) {
        *self.google_sync_hook.borrow_mut() = Some(Box::new(hook));
    }

    pub fn request_google_sync(&self) {
        if let Some(hook) = self.google_sync_hook.borrow().as_ref() {
            hook();
        }
    }

    fn submit(&self, ui: &AppWindow, text: &str) -> anyhow::Result<()> {
        let (utc, local) = now();
        let trimmed = text.trim();
        let lower = trimmed.to_lowercase();
        let prefix = ["set location ", "weather location ", "location "]
            .into_iter()
            .find(|p| lower.starts_with(p));
        if let (Some(p), Some(hook)) = (prefix, self.location_hook.borrow().as_ref()) {
            let query = trimmed[p.len()..].trim();
            hook(query);
            self.show_result(
                ui,
                &format!("LOOKING UP {} …", query.to_uppercase()),
                false,
                false,
            );
            ui.global::<Dash>().set_command(SharedString::new());
            return Ok(());
        }
        let Some(cmd) = command::parse(text, local) else {
            if trimmed.is_empty() {
                return Ok(());
            }
            match self.ask_hook.borrow().as_ref() {
                Some(ask) => {
                    self.show_result(ui, "", false, false);
                    ui.global::<Dash>().set_command(SharedString::new());
                    ask(ui, trimmed);
                }
                None => self.show_result(ui, "NOT A CLOCK COMMAND", false, false),
            }
            return Ok(());
        };
        let sync_google = matches!(&cmd, command::Command::AddReminder { time: None, .. });
        let tab = tab_for(&cmd);
        let applied = actions::apply(&self.store, cmd, utc, local)?;
        // Adding from the command bar opens that item's tab. It isn't a tap, so it
        // doesn't change the saved tab.
        if let Some(tab) = tab {
            ui.global::<Dash>().set_tab(tab.into());
        }
        if sync_google {
            self.request_google_sync();
        }
        let can_undo = applied.undo.is_some();
        *self.undo.borrow_mut() = applied.undo;
        self.show_result(ui, &applied.summary, true, can_undo);
        if let Some(speak) = self.speak_hook.borrow().as_ref() {
            speak(ui, &applied.summary);
        }
        ui.global::<Dash>().set_command(SharedString::new());
        Ok(())
    }

    /// A one-line message in the command bar (no UNDO).
    pub fn notify(&self, ui: &AppWindow, text: &str) {
        self.show_result(ui, text, false, false);
    }

    fn offer_undo(&self, ui: &AppWindow, msg: &str, undo: Undo) {
        *self.undo.borrow_mut() = Some(undo);
        self.show_result(ui, msg, false, true);
    }

    fn show_result(&self, ui: &AppWindow, text: &str, builtin: bool, can_undo: bool) {
        let dash = ui.global::<Dash>();
        dash.set_result(text.into());
        dash.set_result_builtin(builtin);
        dash.set_can_undo(can_undo);
        if !can_undo {
            self.undo.borrow_mut().take();
        }
    }

    /// Reload everything from the store.
    pub fn refresh(&self, ui: &AppWindow) {
        if let Err(e) = self.try_refresh(ui) {
            tracing::error!("refresh failed: {e:#}");
        }
    }

    fn try_refresh(&self, ui: &AppWindow) -> anyhow::Result<()> {
        let (utc, local) = now();
        let dash = ui.global::<Dash>();

        let timers = self.store.timers()?;
        self.timers
            .set_vec(timers.iter().map(|t| timer_row(t, utc)).collect::<Vec<_>>());

        let alarms = self.store.alarms()?;
        self.alarms.set_vec(
            alarms
                .iter()
                .map(|a| AlarmRow {
                    id: a.id as i32,
                    time: a.time_local.format("%-I:%M").to_string().into(),
                    ampm: a.time_local.format("%p").to_string().into(),
                    days: days_label(a.days).into(),
                    label: a.label.as_str().into(),
                    enabled: a.enabled,
                })
                .collect::<Vec<_>>(),
        );

        let reminders = self.store.reminders()?;
        self.reminders.set_vec(
            reminders
                .iter()
                .map(|r| ReminderRow {
                    id: r.id as i32,
                    text: r.text.as_str().into(),
                    when: match (r.due_date, r.due_time) {
                        (Some(d), Some(t)) => format!("{} {}", day_word(d, local), time12(t)),
                        (Some(d), None) => day_word(d, local),
                        _ => String::new(),
                    }
                    .into(),
                    tag: match (r.source, r.due_time) {
                        (Source::Google, None) => "GOOGLE",
                        (_, Some(_)) => "LOCAL",
                        _ => "",
                    }
                    .into(),
                    done: r.done,
                })
                .collect::<Vec<_>>(),
        );

        // Idle info strip
        let next = alarms
            .iter()
            .filter(|a| a.enabled)
            .filter_map(|a| a.next_fire_utc)
            .min()
            .map(|n| n.with_timezone(&Local).naive_local());
        let next_label = next.map(|n| {
            let day = day_word(n.date(), local);
            if day == "TODAY" {
                time12(n.time())
            } else {
                format!("{day} {}", time12(n.time()))
            }
        });
        let open = reminders.iter().filter(|r| !r.done).count();
        dash.set_open_reminders(open.to_string().into());
        dash.set_next_timer(next_timer(&timers, utc).into());
        dash.set_next_alarm(
            next_alarm(&alarms, local, |n| n.with_timezone(&Local).naive_local()).into(),
        );
        dash.set_next_reminder(next_reminder(&reminders, local).into());

        let mut strip = vec![match &next_label {
            Some(l) => format!("NEXT ALARM {l}"),
            None => "NO ALARMS".into(),
        }];
        strip.push(match timers.len() {
            0 => "NO TIMERS".into(),
            1 => "1 TIMER".into(),
            n => format!("{n} TIMERS"),
        });
        strip.push(match open {
            0 => "NO REMINDERS".into(),
            1 => "1 REMINDER".into(),
            n => format!("{n} REMINDERS"),
        });
        *self.info_strip.borrow_mut() = strip.join(" · ");

        // Timeline markers for today
        let today = local.date();
        let mut markers = Vec::new();
        // Every enabled alarm due in the next 24 hours, at its time of day;
        // ones whose time today has passed fire tomorrow and are drawn dimmer.
        for a in alarms.iter().filter(|a| a.enabled) {
            if let Some(n) = a
                .next_fire_utc
                .map(|n| n.with_timezone(&Local).naive_local())
            {
                if n >= local && n - local < chrono::Duration::hours(24) {
                    markers.push(Marker {
                        pos: day_fraction(n),
                        kind: 0,
                        label: time12(n.time()).into(),
                        later: n.date() != today,
                    });
                }
            }
        }
        for r in reminders.iter().filter(|r| !r.done) {
            if let Some(at) = r.fires_at().filter(|at| at.date() == today) {
                markers.push(Marker {
                    pos: day_fraction(at),
                    kind: 1,
                    ..Default::default()
                });
            }
        }
        for t in &timers {
            if let Some(end) = t.ends_utc.map(|e| e.with_timezone(&Local).naive_local()) {
                if end.date() == today && end > local {
                    markers.push(Marker {
                        pos: day_fraction(end),
                        kind: 2,
                        ..Default::default()
                    });
                }
            }
        }
        for event in ui.global::<Google>().get_events().iter() {
            if event.timed {
                markers.push(Marker {
                    pos: event.position,
                    kind: 3,
                    label: event.title,
                    later: false,
                });
            }
        }
        self.markers.set_vec(markers);
        self.last_minute.set(local.minute());
        Ok(())
    }

    /// Called from the 4 Hz tick: update timer countdowns in place.
    pub fn tick(&self, ui: &AppWindow) {
        let (utc, local) = now();
        if local.minute() != self.last_minute.get() {
            self.refresh(ui); // markers, "TODAY"/"TOMORROW" labels
            return;
        }
        let Ok(timers) = self.store.timers() else {
            return;
        };
        if timers.len() != self.timers.row_count() {
            return self.refresh(ui);
        }
        for (i, t) in timers.iter().enumerate() {
            let row = timer_row(t, utc);
            if self.timers.row_data(i).as_ref() != Some(&row) {
                self.timers.set_row_data(i, row);
            }
        }
        let next = SharedString::from(next_timer(&timers, utc));
        let dash = ui.global::<Dash>();
        if dash.get_next_timer() != next {
            dash.set_next_timer(next);
        }
    }

    /// The dashboard has just appeared (at start, or when the screensaver closes): open
    /// Timers if one is running, otherwise the tab the user last tapped.
    pub fn dashboard_shown(&self, ui: &AppWindow) {
        let running = self
            .store
            .timers()
            .map(|ts| ts.iter().any(|t| !t.is_paused()))
            .unwrap_or(false);
        let tab = if running {
            DASH_TABS[0].to_string()
        } else {
            self.last_tab.borrow().clone()
        };
        ui.global::<Dash>().set_tab(tab.into());
    }

    pub fn info_strip(&self) -> String {
        self.info_strip.borrow().clone()
    }
}

// ---------------------------------------------------------------------------
// Deck tab bar: what's next on each tab (docs/DECK-REDESIGN-AGENT.md §4.3)

/// The Deck dashboard's tabs, as saved in the `dash_tab` setting.
pub const DASH_TABS: [&str; 3] = ["timers", "alarms", "reminders"];

/// "6:30 AM" if it's today or within 12 hours, "WED 6:30 AM" within the week, else "22 DEC".
fn when_short(at: NaiveDateTime, now: NaiveDateTime) -> String {
    let ahead = at - now;
    if at.date() == now.date() || ahead <= chrono::Duration::hours(12) {
        time12(at.time())
    } else if ahead < chrono::Duration::days(7) {
        format!("{} {}", at.format("%a"), time12(at.time())).to_uppercase()
    } else {
        at.format("%-d %b").to_string().to_uppercase()
    }
}

/// "TODAY", "TOMORROW", "WED" within the week, else "22 DEC".
fn day_short(d: NaiveDate, now: NaiveDateTime) -> String {
    let days = (d - now.date()).num_days();
    match days {
        0 => "TODAY".into(),
        1 => "TOMORROW".into(),
        2..=6 => d.format("%a").to_string().to_uppercase(),
        _ => d.format("%-d %b").to_string().to_uppercase(),
    }
}

/// Time left on the running timer that ends first; `PAUSED` if all are paused; `NONE`.
pub fn next_timer(timers: &[Timer], now: DateTime<Utc>) -> String {
    if timers.is_empty() {
        return "NONE".into();
    }
    timers
        .iter()
        .filter(|t| !t.is_paused())
        .map(|t| t.remaining(now))
        .min()
        .map(countdown_label)
        .unwrap_or_else(|| "PAUSED".into())
}

/// The next enabled alarm; `ALL OFF` if none is on; `NONE`.
pub fn next_alarm(
    alarms: &[Alarm],
    now: NaiveDateTime,
    to_local: impl Fn(DateTime<Utc>) -> NaiveDateTime,
) -> String {
    if alarms.is_empty() {
        return "NONE".into();
    }
    alarms
        .iter()
        .filter(|a| a.enabled)
        .filter_map(|a| a.next_fire_utc)
        .min()
        .map(|n| when_short(to_local(n), now))
        .unwrap_or_else(|| "ALL OFF".into())
}

/// The next open reminder with a time; `OVERDUE` if one has passed; just the day if the
/// next one has no time; `NO DATE` if none has a date; `NONE`.
pub fn next_reminder(reminders: &[Reminder], now: NaiveDateTime) -> String {
    let open: Vec<_> = reminders.iter().filter(|r| !r.done).collect();
    if open.is_empty() {
        return "NONE".into();
    }
    let today = now.date();
    let overdue = open.iter().any(|r| match (r.due_date, r.fires_at()) {
        (_, Some(at)) => at < now,
        (Some(d), None) => d < today,
        _ => false,
    });
    if overdue {
        return "OVERDUE".into();
    }
    if let Some(at) = open.iter().filter_map(|r| r.fires_at()).min() {
        return when_short(at, now);
    }
    open.iter()
        .filter_map(|r| r.due_date)
        .min()
        .map(|d| day_short(d, now))
        .unwrap_or_else(|| "NO DATE".into())
}

/// Which tab a command-bar command adds to.
fn tab_for(cmd: &command::Command) -> Option<&'static str> {
    match cmd {
        command::Command::StartTimer { .. } => Some("timers"),
        command::Command::AddAlarm { .. } => Some("alarms"),
        command::Command::AddReminder { .. } => Some("reminders"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, NaiveTime, TimeZone};
    use std::time::Duration;

    // Tuesday 15 December 2026, 10:42.
    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 15)
            .unwrap()
            .and_hms_opt(10, 42, 0)
            .unwrap()
    }
    fn utc_now() -> DateTime<Utc> {
        Utc.from_utc_datetime(&now())
    }
    fn at(day: u32, h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
    }
    fn timer(left_secs: u64, paused: bool) -> Timer {
        let left = Duration::from_secs(left_secs);
        Timer {
            id: 1,
            name: "Tea".into(),
            total: Duration::from_secs(600),
            ends_utc: (!paused).then(|| utc_now() + left),
            paused_left: paused.then_some(left),
        }
    }
    fn alarm(fires: Option<NaiveDateTime>, enabled: bool) -> Alarm {
        Alarm {
            id: 1,
            time_local: NaiveTime::from_hms_opt(6, 30, 0).unwrap(),
            days: 0,
            label: String::new(),
            enabled,
            sound: "chime".into(),
            next_fire_utc: fires.map(|f| Utc.from_utc_datetime(&f)),
        }
    }
    fn reminder(date: Option<u32>, time: Option<(u32, u32)>, done: bool) -> Reminder {
        Reminder {
            id: 1,
            text: "Call".into(),
            due_date: date.map(|d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap()),
            due_time: time.map(|(h, m)| NaiveTime::from_hms_opt(h, m, 0).unwrap()),
            done,
            source: Source::Local,
            google_task_id: None,
            google_list_id: None,
            google_etag: None,
            updated_utc: utc_now(),
        }
    }
    fn local(u: DateTime<Utc>) -> NaiveDateTime {
        u.naive_utc()
    }

    #[test]
    fn next_timer_is_the_running_one_that_ends_first() {
        assert_eq!(next_timer(&[], utc_now()), "NONE");
        assert_eq!(next_timer(&[timer(60, true)], utc_now()), "PAUSED");
        let timers = [timer(30, true), timer(600, false), timer(252, false)];
        assert_eq!(next_timer(&timers, utc_now()), "4:12");
    }

    #[test]
    fn next_alarm_formats_by_distance() {
        assert_eq!(next_alarm(&[], now(), local), "NONE");
        assert_eq!(next_alarm(&[alarm(None, false)], now(), local), "ALL OFF");
        // Later today, and tomorrow morning within 12 hours: time only.
        let today = [
            alarm(Some(at(15, 17, 0)), true),
            alarm(Some(at(16, 9, 0)), true),
        ];
        assert_eq!(next_alarm(&today, now(), local), "5:00 PM");
        assert_eq!(
            next_alarm(&[alarm(Some(at(15, 22, 30)), true)], now(), local),
            "10:30 PM"
        );
        // More than 12 hours away: with the day.
        assert_eq!(
            next_alarm(&[alarm(Some(at(16, 23, 0)), true)], now(), local),
            "WED 11:00 PM"
        );
        // A switched-off alarm doesn't count.
        let mixed = [
            alarm(Some(at(15, 11, 0)), false),
            alarm(Some(at(17, 6, 30)), true),
        ];
        assert_eq!(next_alarm(&mixed, now(), local), "THU 6:30 AM");
    }

    #[test]
    fn next_reminder_prefers_timed_and_flags_overdue() {
        assert_eq!(next_reminder(&[], now()), "NONE");
        assert_eq!(next_reminder(&[reminder(None, None, true)], now()), "NONE");
        assert_eq!(
            next_reminder(&[reminder(None, None, false)], now()),
            "NO DATE"
        );
        assert_eq!(
            next_reminder(&[reminder(Some(15), Some((9, 0)), false)], now()),
            "OVERDUE"
        );
        assert_eq!(
            next_reminder(&[reminder(Some(14), None, false)], now()),
            "OVERDUE"
        );
        // A done reminder in the past isn't overdue.
        let list = [
            reminder(Some(14), None, true),
            reminder(Some(16), None, false),
            reminder(Some(15), Some((17, 0)), false),
        ];
        assert_eq!(next_reminder(&list, now()), "5:00 PM");
        assert_eq!(
            next_reminder(&[reminder(Some(15), None, false)], now()),
            "TODAY"
        );
        assert_eq!(
            next_reminder(&[reminder(Some(16), None, false)], now()),
            "TOMORROW"
        );
        assert_eq!(
            next_reminder(&[reminder(Some(18), None, false)], now()),
            "FRI"
        );
        assert_eq!(
            next_reminder(&[reminder(Some(28), None, false)], now()),
            "28 DEC"
        );
        assert_eq!(
            next_reminder(&[reminder(Some(18), Some((8, 0)), false)], now()),
            "FRI 8:00 AM"
        );
    }
}
