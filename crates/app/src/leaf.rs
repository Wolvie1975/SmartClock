//! Nissan Leaf charging: the My-Dashboard snapshot, the estimate math, display
//! text and alerts (docs/LEAF-CHARGING-AGENT.md §3–4). Ported from tvdash.
//!
//! Pure: no UI or store code, and every function takes `now`, so tests use fixed
//! times. Text formatting is generic over the time zone; the app passes `Local`.

use std::fmt::Display;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, TimeZone, Timelike, Utc};
use serde::Deserialize;

/// Keep showing the last good session this long after polls start failing.
const OFFLINE_GRACE_MINS: i64 = 15;
/// A done session stops showing this long after its stop time, even if
/// My-Dashboard never clears it.
const DONE_SHOWN_MINS: i64 = 60;
/// "Almost done" lead time.
pub const WARN_MINS: i64 = 5;
/// "Done" fires only for a charge that ended at most this long ago, so a restart
/// hours later doesn't take over the screen.
const DONE_FRESH_MINS: i64 = 10;
const FETCH_TIMEOUT: StdDuration = StdDuration::from_secs(10);

// ── Snapshot ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChargeBand {
    Normal,
    Cold,
    Deep,
}

impl ChargeBand {
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL BAND",
            Self::Cold => "COLD BAND",
            Self::Deep => "DEEP COLD BAND",
        }
    }
}

/// One charge set on My-Dashboard. Other fields in the snapshot are ignored.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ChargeSession {
    pub start_pct: u8,
    pub band: ChargeBand,
    pub minutes_per_pct: f64,
    pub plugged_in_at: DateTime<Utc>,
    pub stop_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChargeInfo {
    pub target_pct: u8,
    pub session: Option<ChargeSession>,
}

#[derive(Deserialize)]
struct Snapshot {
    charge: ChargeBlock,
}

#[derive(Deserialize)]
struct ChargeBlock {
    target_pct: u8,
    #[serde(default)]
    session: Option<ChargeSession>,
}

pub fn parse_snapshot(json: &str) -> Result<ChargeInfo, String> {
    let snap: Snapshot =
        serde_json::from_str(json).map_err(|e| format!("bad My-Dashboard snapshot: {e}"))?;
    Ok(ChargeInfo {
        target_pct: snap.charge.target_pct,
        session: snap.charge.session,
    })
}

/// The settings URL, trimmed and without a trailing `/`. Empty means off.
pub fn normalize_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_owned()
}

/// `GET {base}/api/snapshot`, read-only.
pub async fn fetch(http: &reqwest::Client, base: &str) -> Result<ChargeInfo, String> {
    let url = format!("{}/api/snapshot", normalize_url(base));
    let resp = http
        .get(url)
        .timeout(FETCH_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("My-Dashboard request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("My-Dashboard answered {status}"));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("reading the My-Dashboard snapshot failed: {e}"))?;
    parse_snapshot(&body)
}

// ── State ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum ChargeEvent {
    /// No URL: the feature is off.
    Off,
    Session {
        target_pct: u8,
        session: Option<ChargeSession>,
    },
    Error(String),
}

#[derive(Debug, Clone, Default)]
pub struct ChargeState {
    pub configured: bool,
    pub target_pct: u8,
    pub last_session: Option<ChargeSession>,
    pub last_ok: Option<DateTime<Utc>>,
    pub last_err: Option<(DateTime<Utc>, String)>,
    /// `stop_at` of a done session dismissed with CHARGER OFF.
    pub dismissed: Option<DateTime<Utc>>,
}

impl ChargeState {
    pub fn apply(&mut self, ev: ChargeEvent, now: DateTime<Utc>) {
        match ev {
            ChargeEvent::Off => *self = Self::default(),
            ChargeEvent::Session {
                target_pct,
                session,
            } => {
                self.configured = true;
                self.target_pct = target_pct;
                self.last_session = session;
                self.last_ok = Some(now);
                self.last_err = None;
            }
            ChargeEvent::Error(msg) => {
                self.configured = true;
                self.last_err = Some((now, msg));
            }
        }
    }

    /// CHARGER OFF: stop showing the current session once it's done.
    pub fn dismiss(&mut self) {
        self.dismissed = self.last_session.as_ref().map(|s| s.stop_at);
    }

    /// The last poll failed (its error is newer than the last success).
    fn failing(&self) -> bool {
        match (self.last_ok, &self.last_err) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(ok), Some((err_at, _))) => *err_at > ok,
        }
    }
}

// ── Math and view ────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct LeafNow {
    pub pct_now: u8,
    pub start_frac: f32,
    pub now_frac: f32,
    pub target_frac: f32,
    pub time_frac: f32,
    pub minutes_left: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LeafView {
    Off,
    Offline,
    Idle,
    Charging(LeafNow),
    Done(LeafNow),
}

impl LeafView {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Offline => "offline",
            Self::Idle => "idle",
            Self::Charging(_) => "charging",
            Self::Done(_) => "done",
        }
    }
}

fn frac(pct: u8) -> f32 {
    (f32::from(pct) / 100.0).clamp(0.0, 1.0)
}

pub fn compute_now(sess: &ChargeSession, target: u8, now: DateTime<Utc>) -> LeafNow {
    let elapsed_min = ((now - sess.plugged_in_at).num_seconds() as f64 / 60.0).max(0.0);
    let gained = if sess.minutes_per_pct > 0.0 {
        (elapsed_min / sess.minutes_per_pct).floor().min(255.0) as u8
    } else {
        0
    };
    let top = target.max(sess.start_pct);
    let pct_now = sess
        .start_pct
        .saturating_add(gained)
        .clamp(sess.start_pct, top);
    let total_secs = (sess.stop_at - sess.plugged_in_at).num_seconds().max(1) as f32;
    let elapsed_secs = (now - sess.plugged_in_at).num_seconds() as f32;
    LeafNow {
        pct_now,
        start_frac: frac(sess.start_pct),
        now_frac: frac(pct_now),
        target_frac: frac(target),
        time_frac: (elapsed_secs / total_secs).clamp(0.0, 1.0),
        minutes_left: (sess.stop_at - now).num_minutes().max(0),
    }
}

fn session_view(state: &ChargeState, sess: &ChargeSession, now: DateTime<Utc>) -> LeafView {
    if now < sess.stop_at {
        return LeafView::Charging(compute_now(sess, state.target_pct, now));
    }
    let dismissed = state.dismissed == Some(sess.stop_at);
    if dismissed || now - sess.stop_at > Duration::minutes(DONE_SHOWN_MINS) {
        return LeafView::Idle;
    }
    LeafView::Done(compute_now(sess, state.target_pct, now))
}

/// What the clock shows now. Keeps the last good session for 15 min while
/// polls fail.
pub fn view(state: &ChargeState, now: DateTime<Utc>) -> LeafView {
    if !state.configured {
        return LeafView::Off;
    }
    if state.failing() {
        let within_grace = state
            .last_ok
            .is_some_and(|ok| now - ok <= Duration::minutes(OFFLINE_GRACE_MINS));
        return match (&state.last_session, within_grace) {
            (Some(sess), true) => session_view(state, sess, now),
            (None, true) => LeafView::Idle,
            _ => LeafView::Offline,
        };
    }
    match &state.last_session {
        None => LeafView::Idle,
        Some(sess) => session_view(state, sess, now),
    }
}

// ── Display text ─────────────────────────────────────────────────────

/// Everything the UI shows. All text is uppercase.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeafDisplay {
    /// off | idle | offline | charging | done
    pub state: &'static str,
    pub start: f32,
    pub now: f32,
    pub target: f32,
    pub pct: String,
    pub pct_sub: String,
    pub headline: String,
    pub line2: String,
    pub line3: String,
    pub badge: String,
    pub footer: String,
    pub warning: String,
    pub strip_pct: String,
    pub strip_stop: String,
    pub strip_left: String,
    pub takeover_pct: String,
    pub takeover_detail: String,
    /// Day-timeline marker: stop time as a fraction of its day.
    pub stop_pos: f32,
    pub stop_label: String,
    /// The stop is on a later day than `now`.
    pub stop_later: bool,
    /// Settings status line.
    pub status: String,
}

fn fmt_time<Tz: TimeZone>(dt: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: Display,
{
    dt.with_timezone(tz).format("%-I:%M %p").to_string()
}

/// `1 H 50 M` from 60 minutes up, otherwise `48 M`.
pub fn format_left(mins: i64) -> String {
    let mins = mins.max(0);
    if mins >= 60 {
        format!("{} H {} M", mins / 60, mins % 60)
    } else {
        format!("{mins} M")
    }
}

pub fn display<Tz: TimeZone>(state: &ChargeState, now: DateTime<Utc>, tz: &Tz) -> LeafDisplay
where
    Tz::Offset: Display,
{
    let v = view(state, now);
    let updated = state.last_ok.map(|ok| fmt_time(ok, tz));
    let warning = if state.failing() {
        match &updated {
            Some(t) => format!("CAN'T REACH MY-DASHBOARD · LAST {t}"),
            None => "CAN'T REACH MY-DASHBOARD".into(),
        }
    } else {
        String::new()
    };
    let status = match (&v, &updated) {
        (LeafView::Off, _) => "OFF".to_owned(),
        _ if !warning.is_empty() => warning.clone(),
        (_, Some(t)) => format!("CONNECTED · UPDATED {t}"),
        (_, None) => "CONNECTING…".to_owned(),
    };
    let mut d = LeafDisplay {
        state: v.kind(),
        warning,
        status,
        ..LeafDisplay::default()
    };
    let (ln, done) = match &v {
        LeafView::Charging(ln) => (ln, false),
        LeafView::Done(ln) => (ln, true),
        _ => return d,
    };
    let sess = state
        .last_session
        .as_ref()
        .expect("charging or done has a session");

    let stop_t = fmt_time(sess.stop_at, tz);
    let plug_t = fmt_time(sess.plugged_in_at, tz);
    let reached = state.target_pct.max(sess.start_pct);
    d.start = ln.start_frac;
    d.now = ln.now_frac;
    d.target = ln.target_frac;
    d.line3 = format!("PLUGGED IN {plug_t} AT {}%", sess.start_pct);
    d.footer = format!(
        "{} · {} MIN/1% · UPDATED {}",
        sess.band.name(),
        sess.minutes_per_pct,
        updated.unwrap_or_default()
    );
    let stop_local = sess.stop_at.with_timezone(tz);
    d.stop_pos = stop_local.num_seconds_from_midnight() as f32 / 86_400.0;
    d.stop_later = stop_local.date_naive() > now.with_timezone(tz).date_naive();
    d.stop_label = format!("LEAF {stop_t}");
    d.takeover_pct = format!("{reached}%");
    d.takeover_detail = format!("REACHED AT {stop_t} · {}", d.line3);

    if done {
        d.pct = format!("{reached}%");
        d.pct_sub = "REACHED".into();
        d.headline = "TURN THE CHARGER OFF".into();
        d.line2 = format!("REACHED AT {stop_t}");
        d.badge = "DONE".into();
        d.strip_pct = format!("LEAF {reached}%");
        d.strip_stop = "TURN THE CHARGER OFF".into();
    } else {
        d.pct = format!("{}%", ln.pct_now);
        d.pct_sub = "ESTIMATED".into();
        d.headline = format!("STOP AT {stop_t}");
        d.line2 = format!("{} LEFT", format_left(ln.minutes_left));
        d.badge = format!("CHARGING · TO {}%", state.target_pct);
        d.strip_pct = format!("LEAF ~{}%", ln.pct_now);
        d.strip_stop = format!("STOP AT {stop_t}");
        d.strip_left = format!("{} LEFT", format_left(ln.minutes_left));
    }
    d
}

// ── Alerts ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub enum LeafAlert {
    /// A new session appeared (idle → charging).
    Started { stop_at: DateTime<Utc> },
    /// `WARN_MINS` or less left.
    Soon {
        stop_at: DateTime<Utc>,
        mins_left: i64,
    },
    /// The stop time was reached.
    Done { stop_at: DateTime<Utc>, target: u8 },
    /// The session was removed before its stop time (charging → idle).
    Cancelled,
}

impl LeafAlert {
    /// Only "almost done" and "done" are emailed.
    pub fn emails(&self) -> bool {
        matches!(self, Self::Soon { .. } | Self::Done { .. })
    }

    /// "Done" takes over the screen with the chime.
    pub fn takes_over(&self) -> bool {
        matches!(self, Self::Done { .. })
    }
}

/// Remembers what was already announced, so each alert fires once per session.
/// Stepped every second, so time-based alerts are never a poll late.
#[derive(Debug, Clone, Default)]
pub struct AlertTracker {
    prev: Option<&'static str>,
    soon_for: Option<DateTime<Utc>>,
    done_for: Option<DateTime<Utc>>,
}

impl AlertTracker {
    pub fn step(&mut self, state: &ChargeState, now: DateTime<Utc>) -> Vec<LeafAlert> {
        let v = view(state, now);
        let stop_at = state.last_session.as_ref().map(|s| s.stop_at);
        let mut out = Vec::new();
        match (&v, stop_at) {
            (LeafView::Charging(_), Some(stop_at)) => {
                let secs_left = (stop_at - now).num_seconds();
                if secs_left <= WARN_MINS * 60 && self.soon_for != Some(stop_at) {
                    self.soon_for = Some(stop_at);
                    // Set up with 5 min or less left: "almost done" says it all.
                    out.push(LeafAlert::Soon {
                        stop_at,
                        mins_left: (secs_left + 59) / 60,
                    });
                } else if self.prev == Some("idle") {
                    out.push(LeafAlert::Started { stop_at });
                }
            }
            (LeafView::Done(_), Some(stop_at)) => {
                if self.done_for != Some(stop_at) {
                    self.done_for = Some(stop_at);
                    self.soon_for = Some(stop_at);
                    if now - stop_at <= Duration::minutes(DONE_FRESH_MINS) {
                        out.push(LeafAlert::Done {
                            stop_at,
                            target: state.target_pct,
                        });
                    }
                }
            }
            (LeafView::Idle, _) if self.prev == Some("charging") => out.push(LeafAlert::Cancelled),
            _ => {}
        }
        self.prev = Some(v.kind());
        out
    }
}

/// Notice text for an alert, and how long it stays up.
pub fn alert_notice<Tz: TimeZone>(a: &LeafAlert, tz: &Tz) -> (String, StdDuration)
where
    Tz::Offset: Display,
{
    const SHORT: StdDuration = StdDuration::from_secs(8);
    const LONG: StdDuration = StdDuration::from_secs(30);
    match a {
        LeafAlert::Started { stop_at } => (
            format!("LEAF CHARGING · STOPS AT {}", fmt_time(*stop_at, tz)),
            SHORT,
        ),
        LeafAlert::Soon { stop_at, mins_left } => (
            format!(
                "LEAF ALMOST DONE · STOPS IN {} AT {}",
                format_left(*mins_left),
                fmt_time(*stop_at, tz)
            ),
            LONG,
        ),
        LeafAlert::Done { target, .. } => (
            format!("LEAF REACHED {target}% · TURN THE CHARGER OFF"),
            LONG,
        ),
        LeafAlert::Cancelled => ("LEAF CHARGE CANCELLED".into(), SHORT),
    }
}

/// Email subject and body, for the alerts that are emailed.
pub fn alert_email<Tz: TimeZone>(a: &LeafAlert, tz: &Tz) -> Option<(String, String)>
where
    Tz::Offset: Display,
{
    match a {
        LeafAlert::Soon { stop_at, mins_left } => {
            let t = fmt_time(*stop_at, tz);
            Some((
                format!(
                    "Leaf: {} left · stops at {t}",
                    format_left(*mins_left).to_lowercase()
                ),
                format!(
                    "The Leaf charge stops at {t}. Get ready to turn the charger off.\n\n— Smart Clock"
                ),
            ))
        }
        LeafAlert::Done { stop_at, target } => {
            let t = fmt_time(*stop_at, tz);
            Some((
                "Leaf: charge done · turn the charger off".into(),
                format!(
                    "The Leaf reached {target}% at {t}. Turn the charger off.\n\n— Smart Clock"
                ),
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    /// CST, UTC−6.
    fn tz() -> FixedOffset {
        FixedOffset::west_opt(6 * 3600).unwrap()
    }

    fn at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 4, h, m, s).unwrap()
    }

    /// Plugged in 9:11 PM CST at 34%, stop 12:10 AM CST.
    fn sample_session() -> ChargeSession {
        ChargeSession {
            start_pct: 34,
            band: ChargeBand::Cold,
            minutes_per_pct: 3.5,
            plugged_in_at: at(3, 11, 0),
            stop_at: at(6, 10, 0),
        }
    }

    fn charging_state(ok_at: DateTime<Utc>) -> ChargeState {
        let mut st = ChargeState::default();
        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: Some(sample_session()),
            },
            ok_at,
        );
        st
    }

    const SNAPSHOT: &str = r#"{
        "tz": "America/Chicago",
        "weather": { "temp": 28 },
        "charge": {
            "target_pct": 85,
            "reminders": true,
            "session": {
                "start_pct": 34,
                "band": "cold",
                "minutes_per_pct": 3.5,
                "plugged_in_at": "2026-12-04T03:11:00Z",
                "needed_pct": 51,
                "minutes": 179,
                "stop_at": "2026-12-04T06:10:00Z"
            }
        }
    }"#;

    #[test]
    fn parses_full_snapshot() {
        let info = parse_snapshot(SNAPSHOT).unwrap();
        assert_eq!(info.target_pct, 85);
        assert_eq!(info.session, Some(sample_session()));
    }

    #[test]
    fn parses_null_session() {
        let json = r#"{ "tz": "America/Chicago",
            "charge": { "target_pct": 80, "reminders": false, "session": null } }"#;
        let info = parse_snapshot(json).unwrap();
        assert_eq!(info.target_pct, 80);
        assert!(info.session.is_none());
    }

    #[test]
    fn rejects_non_json() {
        assert!(parse_snapshot("<html>502 Bad Gateway</html>").is_err());
    }

    #[test]
    fn normalizes_url() {
        assert_eq!(normalize_url("  http://host:8080/ "), "http://host:8080");
        assert_eq!(normalize_url("   "), "");
    }

    #[test]
    fn off_and_idle_states() {
        let now = at(4, 20, 0);
        let mut st = ChargeState::default();
        assert_eq!(view(&st, now), LeafView::Off);
        assert_eq!(display(&st, now, &tz()).status, "OFF");

        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: None,
            },
            now,
        );
        assert_eq!(view(&st, now), LeafView::Idle);
        let d = display(&st, now, &tz());
        assert_eq!(d.state, "idle");
        assert_eq!(d.status, "CONNECTED · UPDATED 10:20 PM");
    }

    #[test]
    fn off_event_resets_state() {
        let mut st = charging_state(at(4, 20, 0));
        st.dismiss();
        st.apply(ChargeEvent::Off, at(4, 21, 0));
        assert_eq!(view(&st, at(4, 21, 0)), LeafView::Off);
        assert!(st.last_session.is_none() && st.last_ok.is_none() && st.dismissed.is_none());
    }

    #[test]
    fn charging_text() {
        let now = at(4, 20, 0); // 10:20 PM: 69 min in → 34 + floor(69 / 3.5) = 53%
        let st = charging_state(now);
        let d = display(&st, now, &tz());
        assert_eq!(d.state, "charging");
        assert_eq!(d.pct, "53%");
        assert_eq!(d.pct_sub, "ESTIMATED");
        assert_eq!(d.headline, "STOP AT 12:10 AM");
        assert_eq!(d.line2, "1 H 50 M LEFT");
        assert_eq!(d.line3, "PLUGGED IN 9:11 PM AT 34%");
        assert_eq!(d.badge, "CHARGING · TO 85%");
        assert_eq!(d.footer, "COLD BAND · 3.5 MIN/1% · UPDATED 10:20 PM");
        assert_eq!(d.warning, "");
        assert_eq!(d.strip_pct, "LEAF ~53%");
        assert_eq!(d.strip_stop, "STOP AT 12:10 AM");
        assert_eq!(d.strip_left, "1 H 50 M LEFT");
        assert_eq!((d.start, d.now, d.target), (0.34, 0.53, 0.85));
        assert_eq!(d.stop_label, "LEAF 12:10 AM");
        assert!(d.stop_later, "12:10 AM is tomorrow at 10:20 PM");
        assert!((d.stop_pos - 10.0 / 1440.0).abs() < 1e-6);

        // Under an hour left
        let d = display(&st, at(5, 22, 0), &tz());
        assert_eq!(d.line2, "48 M LEFT");

        // 12:02 AM: past midnight, so the stop is today.
        assert!(!display(&st, at(6, 2, 0), &tz()).stop_later);
    }

    #[test]
    fn done_text() {
        let st = charging_state(at(6, 11, 0));
        let d = display(&st, at(6, 11, 0), &tz());
        assert_eq!(d.state, "done");
        assert_eq!(d.pct, "85%");
        assert_eq!(d.pct_sub, "REACHED");
        assert_eq!(d.headline, "TURN THE CHARGER OFF");
        assert_eq!(d.line2, "REACHED AT 12:10 AM");
        assert_eq!(d.line3, "PLUGGED IN 9:11 PM AT 34%");
        assert_eq!(d.badge, "DONE");
        assert_eq!(d.footer, "COLD BAND · 3.5 MIN/1% · UPDATED 12:11 AM");
        assert_eq!(d.strip_pct, "LEAF 85%");
        assert_eq!(d.strip_stop, "TURN THE CHARGER OFF");
        assert_eq!(d.strip_left, "");
        assert_eq!((d.start, d.now, d.target), (0.34, 0.85, 0.85));
        assert_eq!(d.takeover_pct, "85%");
        assert_eq!(
            d.takeover_detail,
            "REACHED AT 12:10 AM · PLUGGED IN 9:11 PM AT 34%"
        );
    }

    #[test]
    fn offline_grace_then_offline() {
        let mut st = charging_state(at(6, 0, 0));
        st.apply(ChargeEvent::Error("timeout".into()), at(6, 5, 0));

        // Within 15 min of the last good poll: keep the session, add the warning.
        let d = display(&st, at(6, 12, 0), &tz());
        assert_eq!(d.state, "done");
        assert_eq!(d.warning, "CAN'T REACH MY-DASHBOARD · LAST 12:00 AM");
        assert_eq!(d.status, d.warning);

        // Over 15 min: offline, News comes back.
        let d = display(&st, at(6, 20, 0), &tz());
        assert_eq!(d.state, "offline");

        // Never reached: offline right away.
        let mut st = ChargeState::default();
        st.apply(ChargeEvent::Error("refused".into()), at(6, 0, 0));
        let d = display(&st, at(6, 0, 0), &tz());
        assert_eq!(d.state, "offline");
        assert_eq!(d.status, "CAN'T REACH MY-DASHBOARD");
    }

    #[test]
    fn done_ends_on_dismiss_or_after_an_hour() {
        let mut st = charging_state(at(6, 11, 0));
        assert_eq!(view(&st, at(6, 11, 0)).kind(), "done");
        assert_eq!(view(&st, at(7, 10, 0)).kind(), "done");
        assert_eq!(view(&st, at(7, 10, 1)).kind(), "idle");

        st.dismiss();
        assert_eq!(view(&st, at(6, 12, 0)).kind(), "idle");

        // A new session shows again.
        let mut next = sample_session();
        next.stop_at = at(9, 0, 0);
        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: Some(next),
            },
            at(6, 13, 0),
        );
        assert_eq!(view(&st, at(6, 13, 0)).kind(), "charging");
    }

    #[test]
    fn target_below_start_never_lowers_estimate() {
        let sess = sample_session();
        let ln = compute_now(&sess, 20, at(4, 20, 0));
        assert_eq!(ln.pct_now, 34);
        assert_eq!(compute_now(&sess, 20, sess.plugged_in_at).pct_now, 34);
    }

    #[test]
    fn zero_rate_gains_nothing() {
        let mut sess = sample_session();
        sess.minutes_per_pct = 0.0;
        assert_eq!(compute_now(&sess, 85, at(5, 0, 0)).pct_now, 34);
    }

    #[test]
    fn time_frac_clamps_0_to_1() {
        let sess = sample_session();
        assert_eq!(compute_now(&sess, 85, sess.plugged_in_at).time_frac, 0.0);
        assert_eq!(compute_now(&sess, 85, sess.stop_at).time_frac, 1.0);
        assert_eq!(
            compute_now(&sess, 85, sess.stop_at + Duration::minutes(10)).time_frac,
            1.0
        );
    }

    #[test]
    fn format_left_hours_and_minutes() {
        assert_eq!(format_left(110), "1 H 50 M");
        assert_eq!(format_left(60), "1 H 0 M");
        assert_eq!(format_left(48), "48 M");
        assert_eq!(format_left(-3), "0 M");
    }

    #[test]
    fn alerts_start_soon_done_once_each() {
        let sess = sample_session();
        let mut st = ChargeState::default();
        let mut tr = AlertTracker::default();

        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: None,
            },
            at(3, 0, 0),
        );
        assert!(tr.step(&st, at(3, 0, 0)).is_empty());

        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: Some(sess.clone()),
            },
            at(3, 12, 0),
        );
        assert_eq!(
            tr.step(&st, at(3, 12, 0)),
            vec![LeafAlert::Started {
                stop_at: sess.stop_at
            }]
        );
        assert!(tr.step(&st, at(4, 0, 0)).is_empty());

        // 5 m 30 s left → nothing; 5 m → Soon; 4 m 30 s → nothing more.
        assert!(tr.step(&st, at(6, 4, 30)).is_empty());
        assert_eq!(
            tr.step(&st, at(6, 5, 0)),
            vec![LeafAlert::Soon {
                stop_at: sess.stop_at,
                mins_left: 5
            }]
        );
        assert!(tr.step(&st, at(6, 5, 30)).is_empty());

        // The step crosses stop_at before any poll → Done fires, once.
        assert_eq!(
            tr.step(&st, at(6, 10, 0)),
            vec![LeafAlert::Done {
                stop_at: sess.stop_at,
                target: 85
            }]
        );
        assert!(tr.step(&st, at(6, 10, 30)).is_empty());
        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: Some(sess.clone()),
            },
            at(6, 11, 0),
        );
        assert!(tr.step(&st, at(6, 11, 0)).is_empty());

        // My-Dashboard clears the session later → no "cancelled".
        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: None,
            },
            at(6, 40, 0),
        );
        assert!(tr.step(&st, at(6, 40, 0)).is_empty());
    }

    #[test]
    fn alert_soon_rounds_up_between_steps() {
        let st = charging_state(at(6, 0, 0));
        let mut tr = AlertTracker::default();
        assert!(
            tr.step(&st, at(6, 0, 0)).is_empty(),
            "startup mid-charge: no Started"
        );
        assert_eq!(
            tr.step(&st, at(6, 5, 20)),
            vec![LeafAlert::Soon {
                stop_at: sample_session().stop_at,
                mins_left: 5
            }]
        );
    }

    #[test]
    fn late_session_shows_soon_not_started() {
        let mut st = ChargeState::default();
        let mut tr = AlertTracker::default();
        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: None,
            },
            at(6, 0, 0),
        );
        tr.step(&st, at(6, 0, 0));
        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: Some(sample_session()),
            },
            at(6, 7, 0),
        );
        assert_eq!(
            tr.step(&st, at(6, 7, 0)),
            vec![LeafAlert::Soon {
                stop_at: sample_session().stop_at,
                mins_left: 3
            }]
        );
    }

    #[test]
    fn alert_cancelled_and_stale_done_skipped() {
        let mut st = charging_state(at(4, 0, 0));
        let mut tr = AlertTracker::default();
        tr.step(&st, at(4, 0, 0));
        st.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: None,
            },
            at(4, 1, 0),
        );
        assert_eq!(tr.step(&st, at(4, 1, 0)), vec![LeafAlert::Cancelled]);

        // Started 20 min after the stop time: no late Done, but it's marked seen.
        let st2 = charging_state(at(6, 30, 0));
        let mut tr2 = AlertTracker::default();
        assert!(tr2.step(&st2, at(6, 30, 0)).is_empty());
        assert!(tr2.step(&st2, at(6, 31, 0)).is_empty());
    }

    #[test]
    fn dismissing_done_is_not_a_cancel() {
        let mut st = charging_state(at(6, 0, 0));
        let mut tr = AlertTracker::default();
        tr.step(&st, at(6, 0, 0));
        assert_eq!(tr.step(&st, at(6, 10, 0)).len(), 1); // Done
        st.dismiss();
        assert!(tr.step(&st, at(6, 11, 0)).is_empty());
    }

    #[test]
    fn alert_texts() {
        let tz = tz();
        let stop_at = sample_session().stop_at;

        let started = LeafAlert::Started { stop_at };
        assert_eq!(
            alert_notice(&started, &tz),
            (
                "LEAF CHARGING · STOPS AT 12:10 AM".into(),
                StdDuration::from_secs(8)
            )
        );
        assert!(alert_email(&started, &tz).is_none());
        assert!(!started.emails() && !started.takes_over());

        let soon = LeafAlert::Soon {
            stop_at,
            mins_left: 5,
        };
        assert_eq!(
            alert_notice(&soon, &tz),
            (
                "LEAF ALMOST DONE · STOPS IN 5 M AT 12:10 AM".into(),
                StdDuration::from_secs(30)
            )
        );
        let (subj, body) = alert_email(&soon, &tz).unwrap();
        assert_eq!(subj, "Leaf: 5 m left · stops at 12:10 AM");
        assert_eq!(
            body,
            "The Leaf charge stops at 12:10 AM. Get ready to turn the charger off.\n\n— Smart Clock"
        );
        assert!(soon.emails() && !soon.takes_over());

        let done = LeafAlert::Done {
            stop_at,
            target: 85,
        };
        assert_eq!(
            alert_notice(&done, &tz).0,
            "LEAF REACHED 85% · TURN THE CHARGER OFF"
        );
        let (subj, body) = alert_email(&done, &tz).unwrap();
        assert_eq!(subj, "Leaf: charge done · turn the charger off");
        assert_eq!(
            body,
            "The Leaf reached 85% at 12:10 AM. Turn the charger off.\n\n— Smart Clock"
        );
        assert!(done.emails() && done.takes_over());

        assert_eq!(
            alert_notice(&LeafAlert::Cancelled, &tz).0,
            "LEAF CHARGE CANCELLED"
        );
        assert!(!LeafAlert::Cancelled.emails());
    }
}
