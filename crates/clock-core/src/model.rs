//! Domain types for timers, day countdowns and reminders, and the pure time logic around
//! them.
//!
//! Wall-clock values (reminder due dates and times, countdown days) are local and naive.
//! Instants (timer end) are UTC. Convert at the edges with [`local_to_utc`].

use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Timers

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timer {
    pub id: i64,
    pub name: String,
    pub total: Duration,
    /// `None` while paused.
    pub ends_utc: Option<DateTime<Utc>>,
    /// Set while paused.
    pub paused_left: Option<Duration>,
}

impl Timer {
    pub fn is_paused(&self) -> bool {
        self.ends_utc.is_none()
    }

    pub fn remaining(&self, now: DateTime<Utc>) -> Duration {
        match self.ends_utc {
            Some(end) => (end - now).to_std().unwrap_or(Duration::ZERO),
            None => self.paused_left.unwrap_or(Duration::ZERO),
        }
    }

    pub fn is_finished(&self, now: DateTime<Utc>) -> bool {
        !self.is_paused() && self.remaining(now).is_zero()
    }

    /// 0.0 (just started) → 1.0 (done).
    pub fn progress(&self, now: DateTime<Utc>) -> f32 {
        if self.total.is_zero() {
            return 1.0;
        }
        1.0 - (self.remaining(now).as_secs_f32() / self.total.as_secs_f32()).clamp(0.0, 1.0)
    }
}

/// "20m", "1h 15m", "90s" → "20 MIN", "1 H 15 MIN", "1 MIN 30 S". Used for default timer names.
pub fn duration_label(d: Duration) -> String {
    let s = d.as_secs();
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(format!("{h} H"));
    }
    if m > 0 {
        parts.push(format!("{m} MIN"));
    }
    if sec > 0 || parts.is_empty() {
        parts.push(format!("{sec} S"));
    }
    parts.join(" ")
}

/// Countdown text: "4:59", "1:02:03".
pub fn countdown_label(d: Duration) -> String {
    let s = d.as_secs() + u64::from(d.subsec_nanos() > 0); // round up: never show 0:00 early
    let (h, m, sec) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{sec:02}")
    } else {
        format!("{m}:{sec:02}")
    }
}

// ---------------------------------------------------------------------------
// Day countdowns

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Countdown {
    pub id: i64,
    pub name: String,
    /// The day it counts down to. A yearly countdown uses only the month and day.
    pub date: NaiveDate,
    /// Rolls over to next year once the day has passed; otherwise it's one-off.
    pub yearly: bool,
}

impl Countdown {
    /// The day it counts down to from `today`, or `None` once a one-off has passed.
    pub fn next(&self, today: NaiveDate) -> Option<NaiveDate> {
        if self.yearly {
            Some(next_yearly(self.date.month(), self.date.day(), today))
        } else {
            (self.date >= today).then_some(self.date)
        }
    }

    /// Days left from `today` (0 on the day), or `None` once a one-off has passed.
    pub fn days_left(&self, today: NaiveDate) -> Option<i64> {
        self.next(today).map(|d| (d - today).num_days())
    }
}

/// The next `month`/`day` on or after `today`. 29 February falls on the 28th in
/// years without it.
pub fn next_yearly(month: u32, day: u32, today: NaiveDate) -> NaiveDate {
    let on = |year: i32| {
        NaiveDate::from_ymd_opt(year, month, day)
            .or_else(|| NaiveDate::from_ymd_opt(year, month, day - 1))
            .expect("a valid month and day")
    };
    let this_year = on(today.year());
    if this_year >= today {
        this_year
    } else {
        on(today.year() + 1)
    }
}

/// "TODAY", "TOMORROW", "9 DAYS".
pub fn days_left_label(days: i64) -> String {
    match days {
        0 => "TODAY".into(),
        1 => "TOMORROW".into(),
        n => format!("{n} DAYS"),
    }
}

/// Local wall-clock → UTC. In a DST gap (the time doesn't exist) it moves forward an hour;
/// in an overlap it takes the earlier instant.
pub fn local_to_utc(local: NaiveDateTime) -> DateTime<Utc> {
    Local
        .from_local_datetime(&local)
        .earliest()
        .or_else(|| {
            Local
                .from_local_datetime(&(local + chrono::Duration::hours(1)))
                .earliest()
        })
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&local))
}

/// 12-hour "7:05 AM".
pub fn time12(t: NaiveTime) -> String {
    t.format("%-I:%M %p").to_string()
}

// ---------------------------------------------------------------------------
// Reminders

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Local,
    Google,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Local => "local",
            Source::Google => "google",
        }
    }
    pub fn parse(s: &str) -> Self {
        if s == "google" {
            Source::Google
        } else {
            Source::Local
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reminder {
    pub id: i64,
    pub text: String,
    pub due_date: Option<NaiveDate>,
    pub due_time: Option<NaiveTime>,
    pub done: bool,
    pub source: Source,
    pub google_task_id: Option<String>,
    pub google_list_id: Option<String>,
    pub google_etag: Option<String>,
    pub updated_utc: DateTime<Utc>,
}

pub struct GoogleTaskUpdate<'a> {
    pub text: &'a str,
    pub due_date: Option<NaiveDate>,
    pub done: bool,
    pub task_id: &'a str,
    pub list_id: &'a str,
    pub etag: Option<&'a str>,
    pub updated_utc: DateTime<Utc>,
}

impl Reminder {
    /// Timed reminders stay local; the Tasks API can't store a time of day (section 12.4).
    pub fn syncs_to_google(&self) -> bool {
        self.due_time.is_none()
    }

    /// When a timed reminder fires (local). Untimed reminders never fire.
    pub fn fires_at(&self) -> Option<NaiveDateTime> {
        Some(self.due_date?.and_time(self.due_time?))
    }
}

// ---------------------------------------------------------------------------
// Assistant conversations

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    pub id: i64,
    pub title: String,
    /// "local" or "cloud".
    pub mode: String,
    pub created_utc: DateTime<Utc>,
    pub updated_utc: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub id: i64,
    pub conversation_id: i64,
    /// "user", "assistant" or "notice" (app messages, never sent to a model).
    pub role: String,
    pub content: String,
    /// "LOCAL · LLAMA3.2:3B", "BUILT-IN · NO AI USED", "CLOUD · SENT OFF DEVICE", …
    pub route: String,
    pub cloud: bool,
    /// What the reply changed, e.g. "TIMER · TEA · 4 MIN".
    pub actions: String,
    pub created_utc: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }
    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn yearly_countdowns_roll_over() {
        let xmas = Countdown {
            id: 1,
            name: "Christmas".into(),
            date: day(2026, 12, 25),
            yearly: true,
        };
        assert_eq!(xmas.days_left(day(2026, 12, 16)), Some(9));
        assert_eq!(xmas.days_left(day(2026, 12, 25)), Some(0));
        assert_eq!(xmas.next(day(2026, 12, 26)), Some(day(2027, 12, 25)));
        // 29 February, in a year without one.
        assert_eq!(next_yearly(2, 29, day(2027, 1, 1)), day(2027, 2, 28));
        assert_eq!(next_yearly(2, 29, day(2028, 1, 1)), day(2028, 2, 29));
    }

    #[test]
    fn one_off_countdowns_end() {
        let trip = Countdown {
            id: 2,
            name: "Vacation".into(),
            date: day(2027, 6, 3),
            yearly: false,
        };
        assert_eq!(trip.days_left(day(2027, 6, 2)), Some(1));
        assert_eq!(trip.days_left(day(2027, 6, 3)), Some(0));
        assert_eq!(trip.days_left(day(2027, 6, 4)), None);
    }

    #[test]
    fn labels() {
        assert_eq!(days_left_label(0), "TODAY");
        assert_eq!(days_left_label(1), "TOMORROW");
        assert_eq!(days_left_label(9), "9 DAYS");
        assert_eq!(time12(t(0, 5)), "12:05 AM");
        assert_eq!(time12(t(17, 30)), "5:30 PM");
        assert_eq!(duration_label(Duration::from_secs(75 * 60)), "1 H 15 MIN");
        assert_eq!(duration_label(Duration::from_secs(90)), "1 MIN 30 S");
        assert_eq!(countdown_label(Duration::from_millis(299_400)), "5:00");
        assert_eq!(countdown_label(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn timer_remaining_and_progress() {
        let now = Utc.with_ymd_and_hms(2026, 11, 13, 12, 0, 0).unwrap();
        let mut timer = Timer {
            id: 1,
            name: "Tea".into(),
            total: Duration::from_secs(240),
            ends_utc: Some(now + chrono::Duration::seconds(60)),
            paused_left: None,
        };
        assert_eq!(timer.remaining(now), Duration::from_secs(60));
        assert!((timer.progress(now) - 0.75).abs() < 1e-6);
        assert!(!timer.is_finished(now));
        assert!(timer.is_finished(now + chrono::Duration::seconds(61)));

        timer.ends_utc = None;
        timer.paused_left = Some(Duration::from_secs(30));
        assert!(timer.is_paused());
        assert_eq!(
            timer.remaining(now + chrono::Duration::hours(5)),
            Duration::from_secs(30)
        );
    }
}
