use chrono::{DateTime, Duration, TimeZone, Utc};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChargeBand {
    Normal,
    Cold,
    Deep,
}

impl ChargeBand {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL BAND",
            Self::Cold => "COLD BAND",
            Self::Deep => "DEEP COLD BAND",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ChargeSession {
    pub start_pct: u32,
    pub band: ChargeBand,
    pub minutes_per_pct: f64,
    pub plugged_in_at: DateTime<Utc>,
    #[serde(default)]
    pub needed_pct: u32,
    #[serde(default)]
    pub minutes: u32,
    pub stop_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChargeInfo {
    pub target_pct: u32,
    pub session: Option<ChargeSession>,
}

#[derive(Debug, Deserialize)]
struct SnapshotPayload {
    charge: ChargePayload,
}

#[derive(Debug, Deserialize)]
struct ChargePayload {
    target_pct: u32,
    #[serde(default)]
    session: Option<ChargeSession>,
}

pub fn parse_snapshot(raw: &str) -> Result<ChargeInfo, String> {
    let payload: SnapshotPayload =
        serde_json::from_str(raw).map_err(|e| format!("invalid snapshot JSON: {e}"))?;
    Ok(ChargeInfo {
        target_pct: payload.charge.target_pct,
        session: payload.charge.session,
    })
}

pub async fn fetch(client: &Client, base: &str) -> Result<ChargeInfo, String> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("missing My-Dashboard URL".to_string());
    }
    let url = format!("{base}/api/snapshot");
    let resp = client
        .get(&url)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let resp = resp
        .error_for_status()
        .map_err(|e| format!("HTTP error: {e}"))?;
    let body = resp
        .text()
        .await
        .map_err(|e| format!("reading response failed: {e}"))?;
    parse_snapshot(&body)
}

#[derive(Debug, Clone)]
pub enum ChargeEvent {
    Off,
    Session {
        target_pct: u32,
        session: Option<ChargeSession>,
    },
    Error(String),
}

#[derive(Debug, Clone, Default)]
pub struct ChargeState {
    pub configured: bool,
    pub target_pct: u32,
    pub last_session: Option<ChargeSession>,
    pub last_ok: Option<DateTime<Utc>>,
    pub last_err: Option<(DateTime<Utc>, String)>,
}

impl ChargeState {
    pub fn apply(&mut self, ev: ChargeEvent, now: DateTime<Utc>) {
        match ev {
            ChargeEvent::Off => {
                *self = Self::default();
            }
            ChargeEvent::Session {
                target_pct,
                session,
            } => {
                self.configured = true;
                self.target_pct = target_pct;
                self.last_session = session;
                self.last_ok = Some(now);
            }
            ChargeEvent::Error(msg) => {
                self.configured = true;
                self.last_err = Some((now, msg));
            }
        }
    }

    pub fn last_poll_failed(&self) -> bool {
        match (&self.last_err, self.last_ok) {
            (Some((err_t, _)), Some(ok_t)) => *err_t > ok_t,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }

    pub fn view(&self, now: DateTime<Utc>) -> LeafView {
        if !self.configured {
            return LeafView::Off;
        }
        if self.last_poll_failed() {
            let stale = match self.last_ok {
                None => true,
                Some(ok_t) => now - ok_t > Duration::minutes(15),
            };
            if stale {
                return LeafView::Offline;
            }
        }
        match &self.last_session {
            None => {
                if self.last_ok.is_some() {
                    LeafView::Idle
                } else {
                    LeafView::Offline
                }
            }
            Some(s) => {
                if now < s.stop_at {
                    LeafView::Charging
                } else {
                    LeafView::Done
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafView {
    Off,
    Idle,
    Offline,
    Charging,
    Done,
}

impl LeafView {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Idle => "idle",
            Self::Offline => "offline",
            Self::Charging => "charging",
            Self::Done => "done",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Charging | Self::Done)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputedNow {
    pub pct_now: u32,
    pub time_frac: f32,
    pub start_frac: f32,
    pub now_frac: f32,
    pub target_frac: f32,
    pub minutes_left: u32,
}

pub fn compute_now(session: &ChargeSession, target_pct: u32, now: DateTime<Utc>) -> ComputedNow {
    let elapsed_secs = (now - session.plugged_in_at).num_seconds().max(0);
    let elapsed_min = elapsed_secs as f64 / 60.0;
    let gained = if session.minutes_per_pct > 0.0 {
        (elapsed_min / session.minutes_per_pct).floor() as u32
    } else {
        0
    };
    let effective_target = target_pct.max(session.start_pct);
    let pct_now = (session.start_pct + gained).clamp(session.start_pct, effective_target);

    let total_secs = (session.stop_at - session.plugged_in_at).num_seconds();
    let time_frac = if total_secs > 0 {
        ((now - session.plugged_in_at).num_seconds() as f32 / total_secs as f32).clamp(0.0, 1.0)
    } else if now >= session.stop_at {
        1.0
    } else {
        0.0
    };

    let minutes_left = ((session.stop_at - now).num_seconds().max(0) / 60) as u32;

    ComputedNow {
        pct_now,
        time_frac,
        start_frac: (session.start_pct as f32 / 100.0).clamp(0.0, 1.0),
        now_frac: (pct_now as f32 / 100.0).clamp(0.0, 1.0),
        target_frac: (effective_target as f32 / 100.0).clamp(0.0, 1.0),
        minutes_left,
    }
}

pub fn format_left(minutes: u32) -> String {
    if minutes >= 60 {
        format!("{} H {} M", minutes / 60, minutes % 60)
    } else {
        format!("{minutes} M")
    }
}

pub fn format_time<Tz: TimeZone>(dt: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    dt.with_timezone(tz).format("%-I:%M %p").to_string()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeafDisplay {
    pub state: &'static str,
    pub active: bool,
    pub start: f32,
    pub now: f32,
    pub target: f32,
    pub pct: String,
    pub pct_sub: String,
    pub badge: String,
    pub headline: String,
    pub line2: String,
    pub line3: String,
    pub footer: String,
    pub warning: String,
    pub strip_pct: String,
    pub strip_stop: String,
    pub strip_left: String,
    pub takeover_pct: String,
    pub takeover_detail: String,
    pub status: String,
    /// "UPDATED 10:40 AM" after a successful poll (Deck Leaf panel).
    pub updated: String,
    /// "34% → 85%" during a session (Deck Leaf panel).
    pub range: String,
}

pub fn display<Tz: TimeZone>(state: &ChargeState, now: DateTime<Utc>, tz: &Tz) -> LeafDisplay
where
    Tz::Offset: std::fmt::Display,
{
    let view = state.view(now);
    let status = match view {
        LeafView::Off => "OFF".to_string(),
        LeafView::Offline => "CAN'T REACH MY-DASHBOARD".to_string(),
        _ => match state.last_ok {
            Some(ok_t) => format!("CONNECTED · UPDATED {}", format_time(ok_t, tz)),
            None => "CONNECTED".to_string(),
        },
    };

    let mut out = LeafDisplay {
        state: view.as_str(),
        active: view.is_active(),
        status,
        updated: match view {
            LeafView::Off | LeafView::Offline => String::new(),
            _ => state
                .last_ok
                .map(|t| format!("UPDATED {}", format_time(t, tz)))
                .unwrap_or_default(),
        },
        ..Default::default()
    };
    // Idle: no battery level (My-Dashboard only sends one during a charge), but the
    // charge target is known. 0 means it hasn't been received yet.
    if view == LeafView::Idle && state.target_pct > 0 {
        out.target = state.target_pct as f32 / 100.0;
    }

    let Some(session) = &state.last_session else {
        return out;
    };
    if !view.is_active() {
        return out;
    }

    let c = compute_now(session, state.target_pct, now);
    out.range = format!("{}% → {}%", session.start_pct, state.target_pct);
    let stop_str = format_time(session.stop_at, tz);
    let plug_str = format_time(session.plugged_in_at, tz);
    let updated_str = state
        .last_ok
        .map(|t| format_time(t, tz))
        .unwrap_or_else(|| format_time(now, tz));

    out.start = c.start_frac;
    out.target = c.target_frac;
    out.line3 = format!("PLUGGED IN {plug_str} AT {}%", session.start_pct);
    out.footer = format!(
        "{} · {} MIN/1% · UPDATED {updated_str}",
        session.band.label(),
        session.minutes_per_pct
    );
    if state.last_poll_failed() {
        if let Some(ok_t) = state.last_ok {
            out.warning = format!("CAN'T REACH MY-DASHBOARD · LAST {}", format_time(ok_t, tz));
        }
    }

    match view {
        LeafView::Charging => {
            let left_str = format!("{} LEFT", format_left(c.minutes_left));
            out.now = c.now_frac;
            out.pct = format!("{}%", c.pct_now);
            out.pct_sub = "ESTIMATED".to_string();
            out.badge = format!("CHARGING · TO {}%", state.target_pct);
            out.headline = format!("STOP AT {stop_str}");
            out.line2 = left_str.clone();
            out.strip_pct = format!("LEAF ~{}%", c.pct_now);
            out.strip_stop = format!("STOP AT {stop_str}");
            out.strip_left = left_str;
        }
        LeafView::Done => {
            out.now = c.target_frac;
            out.pct = format!("{}%", state.target_pct);
            out.pct_sub = "REACHED".to_string();
            out.badge = "DONE".to_string();
            out.headline = "TURN THE CHARGER OFF".to_string();
            out.line2 = format!("REACHED AT {stop_str}");
            out.strip_pct = format!("LEAF {}%", state.target_pct);
            out.strip_stop = "TURN THE CHARGER OFF".to_string();
            out.strip_left = String::new();
            out.takeover_pct = format!("{}%", state.target_pct);
            out.takeover_detail = format!(
                "REACHED AT {stop_str} · PLUGGED IN {plug_str} AT {}%",
                session.start_pct
            );
        }
        _ => {}
    }

    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Started,
    Soon,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeafAlert {
    pub kind: AlertKind,
    pub notice: String,
    pub notice_secs: u64,
    pub takeover: bool,
    pub email: Option<(String, String)>,
}

#[derive(Debug, Default)]
pub struct AlertTracker {
    prev_view: Option<LeafView>,
    seen_soon: HashSet<DateTime<Utc>>,
    seen_done: HashSet<DateTime<Utc>>,
}

impl AlertTracker {
    pub fn step<Tz: TimeZone>(
        &mut self,
        state: &ChargeState,
        now: DateTime<Utc>,
        tz: &Tz,
    ) -> Vec<LeafAlert>
    where
        Tz::Offset: std::fmt::Display,
    {
        let view = state.view(now);
        let mut alerts = Vec::new();

        if view == LeafView::Off {
            self.prev_view = None;
            return alerts;
        }

        match (self.prev_view, view) {
            (Some(LeafView::Idle), LeafView::Charging) => {
                if let Some(s) = &state.last_session {
                    let stop_str = format_time(s.stop_at, tz);
                    alerts.push(LeafAlert {
                        kind: AlertKind::Started,
                        notice: format!("LEAF CHARGING · STOPS AT {stop_str}"),
                        notice_secs: 8,
                        takeover: false,
                        email: None,
                    });
                }
            }
            (Some(LeafView::Charging), LeafView::Idle) => {
                alerts.push(LeafAlert {
                    kind: AlertKind::Cancelled,
                    notice: "LEAF CHARGE CANCELLED".to_string(),
                    notice_secs: 8,
                    takeover: false,
                    email: None,
                });
            }
            _ => {}
        }

        if let Some(s) = &state.last_session {
            let stop_str = format_time(s.stop_at, tz);
            match view {
                LeafView::Charging => {
                    let secs_left = (s.stop_at - now).num_seconds();
                    if secs_left > 0 && secs_left <= 300 && !self.seen_soon.contains(&s.stop_at) {
                        self.seen_soon.insert(s.stop_at);
                        let mins_left = (secs_left + 59) / 60;
                        alerts.push(LeafAlert {
                            kind: AlertKind::Soon,
                            notice: format!(
                                "LEAF ALMOST DONE · STOPS IN {mins_left} M AT {stop_str}"
                            ),
                            notice_secs: 30,
                            takeover: false,
                            email: Some((
                                format!("Leaf: {mins_left} m left · stops at {stop_str}"),
                                format!(
                                    "The Leaf charge stops at {stop_str}. Get ready to turn the charger off.\n\n— Smart Clock"
                                ),
                            )),
                        });
                    }
                }
                LeafView::Done if !self.seen_done.contains(&s.stop_at) => {
                    self.seen_done.insert(s.stop_at);
                    self.seen_soon.insert(s.stop_at);
                    if now - s.stop_at <= Duration::minutes(10) {
                        alerts.push(LeafAlert {
                            kind: AlertKind::Done,
                            notice: format!(
                                "LEAF REACHED {}% · TURN THE CHARGER OFF",
                                state.target_pct
                            ),
                            notice_secs: 30,
                            takeover: true,
                            email: Some((
                                "Leaf: charge done · turn the charger off".to_string(),
                                format!(
                                    "The Leaf reached {}% at {stop_str}. Turn the charger off.\n\n— Smart Clock",
                                    state.target_pct
                                ),
                            )),
                        });
                    }
                }
                _ => {}
            }
        }

        self.prev_view = Some(view);
        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn cst() -> FixedOffset {
        FixedOffset::west_opt(6 * 3600).expect("valid UTC-6 offset")
    }

    fn sample_json() -> &'static str {
        r#"{
  "tz": "America/Chicago",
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
}"#
    }

    fn dt(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    #[test]
    fn parse_snapshot_cases() {
        let info = parse_snapshot(sample_json()).unwrap();
        assert_eq!(info.target_pct, 85);
        let s = info.session.unwrap();
        assert_eq!(s.start_pct, 34);
        assert_eq!(s.band, ChargeBand::Cold);
        assert_eq!(s.minutes_per_pct, 3.5);

        let idle = parse_snapshot(r#"{"charge":{"target_pct":80,"session":null}}"#).unwrap();
        assert_eq!(idle.target_pct, 80);
        assert!(idle.session.is_none());

        assert!(parse_snapshot("not json").is_err());
    }

    #[test]
    fn off_resets_state() {
        let info = parse_snapshot(sample_json()).unwrap();
        let mut state = ChargeState::default();
        let now = dt("2026-12-04T04:20:00Z");
        state.apply(
            ChargeEvent::Session {
                target_pct: info.target_pct,
                session: info.session,
            },
            now,
        );
        assert_eq!(state.view(now), LeafView::Charging);
        state.apply(ChargeEvent::Off, now);
        assert_eq!(state.view(now), LeafView::Off);
        assert!(!state.configured);
        assert!(state.last_session.is_none());
    }

    #[test]
    fn target_below_start_never_pulls_under_start() {
        let info = parse_snapshot(sample_json()).unwrap();
        let session = info.session.unwrap();
        let c = compute_now(&session, 20, dt("2026-12-04T04:20:00Z"));
        assert_eq!(c.pct_now, 34);
    }

    #[test]
    fn display_idle_passes_the_charge_target() {
        let tz = cst();
        let now = dt("2026-12-04T16:40:00Z"); // 10:40 AM CST

        // Never charged: no target yet.
        let mut state = ChargeState {
            configured: true,
            last_ok: Some(now),
            ..Default::default()
        };
        assert_eq!(display(&state, now, &tz).target, 0.0);

        let idle = parse_snapshot(r#"{"charge":{"target_pct":80,"session":null}}"#).unwrap();
        state.apply(
            ChargeEvent::Session {
                target_pct: idle.target_pct,
                session: idle.session,
            },
            now,
        );
        let d = display(&state, now, &tz);
        assert_eq!(d.state, "idle");
        assert!((d.target - 0.80).abs() < 1e-4);
        assert_eq!(d.now, 0.0);
        assert_eq!(d.updated, "UPDATED 10:40 AM");
        assert_eq!(d.range, "");
    }

    #[test]
    fn display_charging_and_done_match_spec() {
        let info = parse_snapshot(sample_json()).unwrap();
        let tz = cst();
        let mut state = ChargeState::default();
        let now_charging = dt("2026-12-04T04:20:00Z"); // 10:20 PM CST
        state.apply(
            ChargeEvent::Session {
                target_pct: info.target_pct,
                session: info.session,
            },
            now_charging,
        );

        let d = display(&state, now_charging, &tz);
        assert_eq!(d.state, "charging");
        assert!(d.active);
        assert_eq!(d.pct, "53%");
        assert_eq!(d.pct_sub, "ESTIMATED");
        assert_eq!(d.headline, "STOP AT 12:10 AM");
        assert_eq!(d.line2, "1 H 50 M LEFT");
        assert_eq!(d.line3, "PLUGGED IN 9:11 PM AT 34%");
        assert_eq!(d.badge, "CHARGING · TO 85%");
        assert_eq!(d.footer, "COLD BAND · 3.5 MIN/1% · UPDATED 10:20 PM");
        assert_eq!(d.warning, "");
        assert_eq!(d.range, "34% → 85%");
        assert_eq!(d.updated, "UPDATED 10:20 PM");
        assert_eq!(d.strip_pct, "LEAF ~53%");
        assert_eq!(d.strip_stop, "STOP AT 12:10 AM");
        assert_eq!(d.strip_left, "1 H 50 M LEFT");
        assert!((d.start - 0.34).abs() < 1e-4);
        assert!((d.now - 0.53).abs() < 1e-4);
        assert!((d.target - 0.85).abs() < 1e-4);

        let now_done = dt("2026-12-04T06:10:00Z"); // 12:10 AM CST
        state.last_ok = Some(now_done);
        let d_done = display(&state, now_done, &tz);
        assert_eq!(d_done.state, "done");
        assert_eq!(d_done.pct, "85%");
        assert_eq!(d_done.pct_sub, "REACHED");
        assert_eq!(d_done.headline, "TURN THE CHARGER OFF");
        assert_eq!(d_done.line2, "REACHED AT 12:10 AM");
        assert_eq!(d_done.badge, "DONE");
        assert_eq!(d_done.strip_pct, "LEAF 85%");
        assert_eq!(d_done.strip_stop, "TURN THE CHARGER OFF");
        assert_eq!(
            d_done.takeover_detail,
            "REACHED AT 12:10 AM · PLUGGED IN 9:11 PM AT 34%"
        );
    }

    #[test]
    fn offline_grace_period_15_min() {
        let info = parse_snapshot(sample_json()).unwrap();
        let tz = cst();
        let mut state = ChargeState::default();
        let t0 = dt("2026-12-04T04:20:00Z");
        state.apply(
            ChargeEvent::Session {
                target_pct: info.target_pct,
                session: info.session,
            },
            t0,
        );
        let t_err = t0 + Duration::minutes(5);
        state.apply(ChargeEvent::Error("timeout".into()), t_err);
        assert_eq!(state.view(t_err), LeafView::Charging);
        let d = display(&state, t_err, &tz);
        assert_eq!(d.warning, "CAN'T REACH MY-DASHBOARD · LAST 10:20 PM");

        let t_stale = t0 + Duration::minutes(16);
        assert_eq!(state.view(t_stale), LeafView::Offline);
    }

    #[test]
    fn alerts_lifecycle_and_edge_cases() {
        let info = parse_snapshot(sample_json()).unwrap();
        let tz = cst();

        // Mid-charge start does not fire Started.
        let mut state = ChargeState::default();
        let mid = dt("2026-12-04T04:20:00Z");
        state.apply(
            ChargeEvent::Session {
                target_pct: info.target_pct,
                session: info.session.clone(),
            },
            mid,
        );
        let mut tracker = AlertTracker::default();
        assert!(tracker.step(&state, mid, &tz).is_empty());

        // Idle -> Charging fires Started.
        let mut tracker = AlertTracker::default();
        state.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: None,
            },
            dt("2026-12-04T03:10:00Z"),
        );
        assert!(tracker
            .step(&state, dt("2026-12-04T03:10:00Z"), &tz)
            .is_empty());
        state.apply(
            ChargeEvent::Session {
                target_pct: info.target_pct,
                session: info.session.clone(),
            },
            dt("2026-12-04T03:12:00Z"),
        );
        let a = tracker.step(&state, dt("2026-12-04T03:12:00Z"), &tz);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].kind, AlertKind::Started);
        assert_eq!(a[0].notice, "LEAF CHARGING · STOPS AT 12:10 AM");
        assert_eq!(a[0].notice_secs, 8);

        // 5 min left fires Soon once.
        let soon_t = dt("2026-12-04T06:05:00Z");
        let a_soon = tracker.step(&state, soon_t, &tz);
        assert_eq!(a_soon.len(), 1);
        assert_eq!(a_soon[0].kind, AlertKind::Soon);
        assert_eq!(
            a_soon[0].notice,
            "LEAF ALMOST DONE · STOPS IN 5 M AT 12:10 AM"
        );
        assert!(a_soon[0].email.is_some());
        assert!(tracker
            .step(&state, soon_t + Duration::seconds(1), &tz)
            .is_empty());

        // At stop_at fires Done once with takeover and email.
        let done_t = dt("2026-12-04T06:10:00Z");
        let a_done = tracker.step(&state, done_t, &tz);
        assert_eq!(a_done.len(), 1);
        assert_eq!(a_done[0].kind, AlertKind::Done);
        assert!(a_done[0].takeover);
        assert!(a_done[0].email.is_some());
        assert!(tracker
            .step(&state, done_t + Duration::seconds(1), &tz)
            .is_empty());

        // Clearing after Done does NOT fire Cancelled.
        state.apply(
            ChargeEvent::Session {
                target_pct: 85,
                session: None,
            },
            done_t + Duration::minutes(1),
        );
        assert!(tracker
            .step(&state, done_t + Duration::minutes(1), &tz)
            .is_empty());

        // Starting >10 min after stop_at suppresses Done, marks seen.
        let mut late_tracker = AlertTracker::default();
        let mut late_state = ChargeState::default();
        late_state.apply(
            ChargeEvent::Session {
                target_pct: info.target_pct,
                session: info.session,
            },
            done_t + Duration::minutes(11),
        );
        assert!(late_tracker
            .step(&late_state, done_t + Duration::minutes(11), &tz)
            .is_empty());
    }
}
