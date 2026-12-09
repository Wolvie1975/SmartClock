# Smart Clock: Leaf charging build spec

Build spec for adding Nissan Leaf charging status to Smart Clock. It ports the Leaf feature from **tvdash** into Smart Clock's Instrument design. Read [HANDOFF.md](../HANDOFF.md) first. Its workflow and Slint lessons apply here.

- **Concept doc:** https://claude.ai/artifact/PNmanvMJ3Dpn548yrXghqu
- **Concept canvas:** https://claude.ai/artifact/9dmPRzoFdy3D5Y8zPhR2Ln (the images below are exported from it)
- **Source to port:** `Wolvie1975/tvdash`:
  - `crates/app/src/leaf.rs`: math, display text, alerts and tests
  - `crates/widgets/src/my_dashboard.rs`: the snapshot fetch
  - `crates/widgets/src/email.rs`: SMTP
  - `crates/core/src/models.rs`: `ChargeBand`, `ChargeSession`

---

## 1. What it does

Smart Clock reads the Leaf's charging session from My-Dashboard and shows it in four places:

1. **Dashboard:** the 4th column (NEWS) becomes **LEAF**, but only while a session is *charging* or *done*.
2. **Screensaver:** one extra line, the Leaf strip, appears above the bottom hairline while charging or done.
3. **Done takeover:** at the stop time, a full-screen overlay with a chime says "TURN THE CHARGER OFF".
4. **Day timeline:** a marker at the stop time while charging (§6.7).
5. **Alerts:**
   - On-screen notices for started, almost done, done and cancelled.
   - Email for almost done and done.

The car reports nothing live. The % shown is an **estimate** calculated from when the car was plugged in, the starting %, and the cold-weather band's minutes per 1%. The UI always labels it ESTIMATED.

**Out of scope:**
- No assistant or tool access to Leaf data, which keeps to the clock-duties scope in HANDOFF.
- No writes to My-Dashboard: Smart Clock only reads from it.

---

## 2. Concept images

All four are 1920×1080 dark theme, except the states board. Text, colours and sizes come from `theme.slint` tokens, so match them by token, not by pixel.

### 2.1 Dashboard: Leaf column while charging
![Dashboard with the Leaf column in place of News](concepts/concept-leaf-dashboard-charging.png)

### 2.2 Screensaver: Leaf strip while charging
![Screensaver with the Leaf strip above the bottom hairline](concepts/concept-leaf-screensaver-charging.png)

### 2.3 Done takeover
![Full-screen done takeover: 85%, TURN THE CHARGER OFF, CHARGER OFF button](concepts/concept-leaf-done-takeover.png)

### 2.4 States: column (charging / done / can't reach), strip variants, on-screen notice
![Leaf column in three states, the two strip variants, and the notice banner](concepts/concept-leaf-states.png)

---

## 3. Data source: My-Dashboard

`GET {url}/api/snapshot`, read-only:
- Use a 10 s timeout and poll every **60 s**.
- `url` is the Settings value, for example `http://127.0.0.1:8080`. Trim it and strip any trailing `/`. An empty URL means the feature is off.
- Only the `charge` block is used. Ignore other keys and keep them optional in serde.

```json
{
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
}
```

- `session` is `null` when no charge is set.
- `band` is one of `normal`, `cold`, `deep`:

| band | name | range |
| --- | --- | --- |
| `normal` | NORMAL BAND | 32°F AND ABOVE |
| `cold` | COLD BAND | 15–31°F |
| `deep` | DEEP COLD BAND | BELOW 15°F |

- Times are UTC. Display them in **local time** with `chrono::Local`, 12-hour, formatted `%-I:%M %p` (as in `clock_core::model::time12`).
- The snapshot's `tz` field is not used.

---

## 4. Core logic: `crates/app/src/leaf.rs` (new, pure, unit-tested)

Port tvdash's `leaf.rs`. Keep it free of UI and store code, so it's testable with fixed times. Make the formatting functions generic over `Tz: TimeZone`; tests use a `FixedOffset` of UTC−6.

### 4.1 Types
- `ChargeBand`, `ChargeSession`, `ChargeInfo { target_pct, session: Option<ChargeSession> }`.
- `parse_snapshot(&str) -> Result<ChargeInfo, String>`.
- `async fetch(&reqwest::Client, base) -> Result<ChargeInfo, String>`.
- `ChargeEvent`, one of:
  - `Off`: no URL.
  - `Session { target_pct, session }`
  - `Error(String)`
- `ChargeState { configured, target_pct, last_session, last_ok, last_err }` with `apply(ev, now)`. `Off` resets everything to the default.

### 4.2 Math (`compute_now`)
- `elapsed_min = max(0, now − plugged_in_at)` in minutes.
- `gained = floor(elapsed_min / minutes_per_pct)`, or 0 if `minutes_per_pct <= 0`.
- `pct_now = clamp(start_pct + gained, start_pct, max(target, start_pct))`.
- `time_frac = clamp((now − plugged_in_at) / (stop_at − plugged_in_at), 0, 1)`.
- `start_frac`, `now_frac` and `target_frac` are the % values / 100.
- `minutes_left = max(0, stop_at − now)` in whole minutes.

### 4.3 View state (`view`)
| State | Rule |
| --- | --- |
| `Off` | not configured (no URL) |
| `Idle` | last poll OK, `session == None` |
| `Charging` | session present and `now < stop_at` |
| `Done` | session present and `now >= stop_at`, until CHARGER OFF is pressed or 1 h after `stop_at` |
| `Offline` | the last poll failed **and** (no good poll yet **or** the last good poll was over **15 min** ago) |

After CHARGER OFF, or 1 h after `stop_at`, a done session counts as `Idle` on the clock even if My-Dashboard still reports it, so News comes back. `ChargeState` remembers the dismissed `stop_at`; a new session (a different `stop_at`) shows as usual. This doesn't fire `Cancelled`, because the previous view is `done`.

If the last poll failed but the last good poll was within 15 min, keep computing `Charging` or `Done` from the last session, and set the warning text. "Last poll failed" means `last_err` is newer than `last_ok`.

### 4.4 Display text (`display` → `LeafDisplay`)
All UI text is UPPERCASE. These strings are the spec. Unit-test them with the sample session (plugged in 9:11 PM CST at 34%, stop 12:10 AM, target 85%, cold band, 3.5 min per 1%, now 10:20 PM):

| Field | Charging | Done |
| --- | --- | --- |
| `state` | `charging` | `done` |
| `pct` / `pct_sub` | `53%` / `ESTIMATED` | `85%` / `REACHED` |
| `headline` | `STOP AT 12:10 AM` | `TURN THE CHARGER OFF` |
| `line2` | `1 H 50 M LEFT` (`48 M LEFT` under an hour) | `REACHED AT 12:10 AM` |
| `line3` | `PLUGGED IN 9:11 PM AT 34%` | same |
| `badge` (column header, right) | `CHARGING · TO 85%` | `DONE` |
| `footer` | `COLD BAND · 3.5 MIN/1% · UPDATED 10:20 PM` | same, with the latest update time |
| `warning` (replaces `footer` when set) | `CAN'T REACH MY-DASHBOARD · LAST 10:20 PM` | same |
| `strip` (screensaver) | `LEAF ~53%` · `STOP AT 12:10 AM` · `1 H 50 M LEFT` | `LEAF 85%` · `TURN THE CHARGER OFF` |
| `start`, `now`, `target` (0..1) | `0.34`, `0.53`, `0.85` | `0.34`, `0.85`, `0.85` |

`format_left(m)`: `"{h} H {m} M"` when 60 or more, otherwise `"{m} M"`.

Off, Idle and Offline don't show anything new, because News stays up. Still fill `state`, so Settings can show a status line (§8).

### 4.5 Alerts (`AlertTracker::step(&state, now) -> Vec<LeafAlert>`)
Step it **every second**, not only on a poll, so the time-based alerts aren't up to 60 s late. Each alert fires once per session, keyed by `stop_at`.

| Alert | Fires when | Notice text | Notice time | Takeover + chime | Email |
| --- | --- | --- | --- | --- | --- |
| `Started` | previous view `idle` → now `charging` | `LEAF CHARGING · STOPS AT 12:10 AM` | 8 s | no | no |
| `Soon` | `charging` and `stop_at − now <= 5 min` (`mins_left = ceil(secs / 60)`) | `LEAF ALMOST DONE · STOPS IN 5 M AT 12:10 AM` | 30 s | no | yes |
| `Done` | first step that sees `done` for this `stop_at`, **and** `now − stop_at <= 10 min` | `LEAF REACHED 85% · TURN THE CHARGER OFF` | 30 s | **yes** | yes |
| `Cancelled` | previous view `charging` → now `idle` | `LEAF CHARGE CANCELLED` | 8 s | no | no |

Rules to keep, all covered by tvdash's tests (port them):
- Starting the clock mid-charge doesn't fire `Started`, because the previous view is unknown.
- If `Soon` fires in the same step as `Started` (a session set up with 5 min or less left), drop `Started` and show only `Soon`.
- Starting the clock more than 10 min after `stop_at` doesn't fire `Done`, but still marks it as seen.
- When `Done` fires, also mark `Soon` as seen.
- My-Dashboard clearing a session after its stop time doesn't fire `Cancelled`, because the previous view is `done`.

**Emails:**

| Alert | Subject | Body |
| --- | --- | --- |
| `Soon` | `Leaf: 5 m left · stops at 12:10 AM` | `The Leaf charge stops at 12:10 AM. Get ready to turn the charger off.\n\n— Smart Clock` |
| `Done` | `Leaf: charge done · turn the charger off` | `The Leaf reached 85% at 12:10 AM. Turn the charger off.\n\n— Smart Clock` |

### 4.6 Tests (required)
Port all of tvdash's `leaf.rs` tests, adjusted to the uppercase strings above. Add these:
- `parse_snapshot` with the full JSON above, with `session: null`, and with non-JSON input, which must return `Err`.
- `ChargeEvent::Off` resets the state to `Off`.
- A target below the start % never pulls the estimate under the start %.

---

## 5. Controller: `crates/app/src/leaf_task.rs` (new)

Model it on `news_task.rs`:
- **Threads:** its own small tokio runtime, and a `std::sync::mpsc` channel back to the UI thread.
- **State:** a `RefCell` for state, and a `tick(&ui)` called from the 4 Hz tick in `main.rs`.

### 5.1 Setup
- **`install(ui, store, dash)`:**
  - Load the settings (§8) and build a `reqwest::Client` with rustls.
  - Wire the `Leaf` global callbacks (§6.1).
  - Render once.
- **Changing the URL in Settings:** bump a `generation` counter and ignore fetch results from an older generation. With an empty URL, `apply(Off)`; with a URL, poll right away.

### 5.2 Each `tick`
1. Drain the events: apply `Session` or `Error` to `ChargeState`, then render.
2. If no fetch is in flight and the poll is due, spawn `leaf::fetch`, then schedule the next poll for 60 s later.
3. Once per wall-clock second:
   - Run `AlertTracker::step` and handle each alert (below).
   - Re-render, at most once per second.
   - Expire the notice when its time is up.

**Handling an alert:**
- Show the notice.
- For `Done`, start the takeover (§7).
- If it emails and email is set up, spawn the send.
- A failed send shows the notice `COULDN'T SEND EMAIL`, 8 s, and logs a `warn!`.

### 5.3 Rendering and wiring
- **Rendering:** write `LeafDisplay` into the `Leaf` global, set `Leaf.active = state ∈ {charging, done}`, and set the Settings status line.
- **Wiring in `main.rs`:**
  - Add `mod leaf; mod leaf_task; mod email;`.
  - Install the controller after `news`, and before `ringer`, because Ringer needs a handle to it (§7).
  - Call `leaf.tick(&ui)` in the tick, before `ringer.tick(&ui)`.

---

## 6. UI (Slint)

Use only `Theme` tokens, and keep everything in `Theme.u` units:
- `accent-fill` / `accent-text` #C6F36B
- `text` #EDEBE3
- `muted` #9C9A8F
- `line` #2E2E29
- `panel` #151512
- `bg` #0E0E0C

The light theme then works for free. Labels use `widgets/label.slint`, which is mono, 13u, with 1.5u letter spacing.

### 6.1 `state.slint`: new `Leaf` global
```slint
export global Leaf {
    in property <bool> active;            // charging or done → swap News for Leaf
    in property <string> state;           // off | idle | offline | charging | done
    in property <float> start; in property <float> now; in property <float> target;  // 0..1
    in property <string> pct; in property <string> pct-sub;
    in property <string> badge; in property <string> headline;
    in property <string> line2; in property <string> line3;
    in property <string> footer; in property <string> warning;
    in property <string> strip-pct; in property <string> strip-stop; in property <string> strip-left;
    in property <float> stop-pos; in property <string> stop-label; in property <bool> stop-later;  // §6.7

    // Takeover
    in property <string> takeover-pct;    // "85%"
    in property <string> takeover-detail; // "REACHED AT 12:10 AM · PLUGGED IN 9:11 PM AT 34%"
    callback charger-off();

    // Notice banner
    in property <string> notice;          // "" = hidden
    callback notice-close();

    // Settings
    in-out property <string> url;
    in-out property <string> smtp-host; in-out property <string> smtp-port;
    in-out property <string> smtp-user; in-out property <string> smtp-password;
    in-out property <string> email-from; in-out property <string> email-to;
    in-out property <bool> email-alerts;
    in property <string> status;          // "CONNECTED · UPDATED 10:20 PM" / "CAN'T REACH MY-DASHBOARD" / "OFF"
    in property <string> email-status;
    callback save-settings();
    callback send-test-email();
}
```
Export it from `app.slint` along with the other globals.

### 6.2 Dashboard column: `widgets/leaf-column.slint` (new) + `dashboard.slint`
In `dashboard.slint`:
- Show `if Leaf.active: LeafColumn { horizontal-stretch: 1; }`.
- Otherwise show `if !Leaf.active: NewsColumn { … }`, exactly as it is now.
- News keeps refreshing in the background.

At 1920×1080 the columns row is **about 208u tall**. That's 1080 minus the header (64), the paddings (20 + 32), the top row (560), the timeline (76), the command bar (60) and three 20u gaps. Everything below must fit inside it (image 2.1). Use News's paddings: 24u left and right.

| Part | Spec |
| --- | --- |
| Header | 44u (`Theme.touch`): `LEAF` in `text`; on the right `Leaf.badge` in `accent-text`. Then a 12u spacer and a hairline, the same as `NewsColumn`. |
| Readout row | 8u top padding. Left: `pct` in mono at 56u, weight 300, with `pct-sub` under it (Label at 11u). Right, 20u gap, with 6u between lines: `headline` in mono at 20u, weight 500 (done: `accent-text`); `line2` (Label, `text`); `line3` (Label, `muted`). Done: `pct` in `accent-text`. |
| Charge bar | 8u top margin, 14u tall, 1px `line` border, radius 3u. Fill 0→`start` in `line`; fill `start`→`now` in `accent-fill`; a 2u `text` tick at `target`, running 4u past the top and bottom. |
| Spacer | stretch |
| Footer | 44u: `warning` in `text` if it's set, otherwise `footer` in `accent-text`. Elide when too long. |

### 6.3 Screensaver strip: `idle.slint`
Inside the drifting rectangle, directly above the existing hairline, add a 20u row followed by a 16u spacer. Show it only `if Leaf.active` (image 2.2). The row has 16u gaps and contains:
1. A **mini bar:** 160u × 10u, with the same fills as §6.2.
2. Charging: `LEAF ~53%` (`text`) · `STOP AT 12:10 AM` (`accent-text`) · `1 H 50 M LEFT` (`text`). The `·` separators are `muted`.
3. Done: `LEAF 85%` · `TURN THE CHARGER OFF` (`accent-text`).

Because it's inside the drift rectangle and under the night-dim overlay, it inherits burn-in drift and night dimming. It updates at most once a minute, so it never counts seconds on a dimmed screen.

### 6.4 Done takeover: `takeover.slint` + `app.slint`
- Add `leaf` to `enum Overlay { none, timer, alarm, leaf }`.
- Add `if root.overlay == Overlay.leaf: LeafTakeover { }` beside the others.
- Build the new `LeafTakeover` from the existing `BigButton` (image 2.3). It's a vertical stack, centred, 28u gaps:
  - `LEAF · CHARGE DONE`: Label at 22u, 4u letter spacing, `text`.
  - `takeover-pct`: mono at 320u, weight 300, `accent-text`.
  - `TURN THE CHARGER OFF`: mono at 56u, weight 500, 2u letter spacing.
  - Charge bar: 720u × 16u, same fills as §6.2, with the start % and target % as Labels at each end.
  - `takeover-detail`: Label at 16u.
  - A 12u spacer.
  - `BigButton { text: "CHARGER OFF"; primary: true; min-width: 420u; }` → `Leaf.charger-off()`.
  - `CHIME PLAYING · STOPS ON ITS OWN AFTER 10 MIN`: a muted Label. Use the real auto-stop minutes.
- **Background:** pulse once a second between `Theme.bg` and `Theme.panel` using `Ring.pulse`, the same as the alarm. Don't use the bright accent flash the timer uses.

### 6.5 Notice banner: `app.slint`
Add the banner on top of the screen content and below the overlays, so it shows on both the dashboard and the idle screen. Show it `if Leaf.notice != ""`:
- **Size and position:** 640u wide, 48u tall, centred horizontally, 16u from the top. On the dashboard, put it under the 64u header instead.
- **Style:** `panel` fill, 1px `line` border, a 2u `accent-fill` top edge, radius 4u.
- **Content:** `LEAF` (`accent-text`), then the message without its "LEAF " prefix (`text`, elided), then a 44u × close button → `Leaf.notice-close()`.

Keep the banner inside its own layout with an explicit width. HANDOFF lesson: an element given `x`/`y` outside a layout takes the full width and catches clicks.

### 6.6 Settings panel: `settings.slint`
Add a **LEAF CHARGING** panel after NIGHT DIMMING, in the same panel style: `panel` fill, `line` border, radius 8u, padding 20u. Use the existing URL-field row pattern, with 130u label columns.

**Fields:**

| Label | Bound to | Notes |
| --- | --- | --- |
| MY-DASHBOARD URL | `Leaf.url` | |
| SMTP HOST | `Leaf.smtp-host` | default `smtp.gmail.com` |
| PORT | `Leaf.smtp-port` | default `587` |
| USERNAME | `Leaf.smtp-user` | |
| APP PASSWORD | `Leaf.smtp-password` | `input-type: password` |
| FROM | `Leaf.email-from` | blank means use the username |
| TO | `Leaf.email-to` | |
| Check: EMAIL "5 MIN LEFT" AND "DONE" ALERTS | `Leaf.email-alerts` | |

**Rows under the fields:**
- `STATUS` with `Leaf.status`.
- `SEND TEST EMAIL` (`TextButton`) with `Leaf.email-status` beside it.

Every edit sets `root.save-status = "UNSAVED CHANGES"`.

**Loading:** APP PASSWORD is filled from the keyring, like the cloud API key. Saving an empty field removes it from the keyring.

**Saving:** don't add arguments to the existing 11-argument `save-settings` callback. The SAVE SETTINGS `TouchArea` calls `root.save(…)` **and then** `Leaf.save-settings()`. The Leaf save reports through `Leaf.status`, so it doesn't overwrite the main save status. The Leaf save runs on the Leaf runtime, because the keyring write can block; the result comes back through the channel.

### 6.7 Day timeline marker: `widgets/timeline.slint`
While charging, mark the stop time on the day timeline (dashboard and idle screen), read from the `Leaf` global:
- `Leaf.stop-pos` (0..1, fraction of the day), `Leaf.stop-label` (`LEAF 12:10 AM`), and `Leaf.stop-later` (true when the stop is tomorrow).
- A 2u stripe the bar's height in `accent-text`, with the caption above the bar like an alarm caption. Use `muted` for both when `stop-later`.
- Show it only while `Leaf.state == "charging"`.

---

## 7. Takeover and sound: `ringing.rs` + `sound.rs`

Ringer owns the overlay and the single `Sound`, so the Leaf takeover goes through it:
- `Ringer::install(ui, store, dash, leaf: Rc<LeafController>)`.
- `LeafController` exposes:
  - `takeover_since() -> Option<Instant>`: `Some` while the takeover is up.
  - `close_takeover()`
- **In `try_tick`'s overlay choice (step 4), the priority order is alarm, then timer, then Leaf:**
  - If an alarm is visible, show the alarm overlay, as now.
  - Otherwise, if a timer is in takeover, show the timer overlay, as now.
  - Otherwise, if `leaf.takeover_since()` is `Some(since)`:
    - If `since.elapsed() >= prefs.autostop`, call `leaf.close_takeover()` and set `Overlay::None`.
    - Otherwise set `Overlay::Leaf` and `sound = Some((Pattern::Chime, prefs.volume))`.
  - Otherwise `Overlay::None`.

  While an alarm or timer is up, the Leaf takeover waits, but its auto-stop clock keeps running from `Done`.
- **`Leaf.charger-off`** calls `close_takeover()` and dismisses the done session (§4.3), so the column goes back to News.
- **New `Pattern::Chime` in `sound.rs`:** a soft two-note chime, every **4 s**. Use the `bell()` envelope at notes 784 Hz then 988 Hz, 0.3 s apart, at about 60% of the alarm's amplitude. Add it to `synth()`.

---

## 8. Settings storage

| Key | Where | Default |
| --- | --- | --- |
| `leaf_url` | `settings` table | empty (off) |
| `smtp_host` | `settings` | `smtp.gmail.com` |
| `smtp_port` | `settings` | `587` (validate 1–65535, or fail the save with `INVALID PORT`) |
| `smtp_user` | `settings` | empty |
| `email_from` | `settings` | empty |
| `email_to` | `settings` | empty |
| `leaf_email_alerts` | `settings` | `true` |
| SMTP app password | **GNOME Keyring** via `secrets::set_blocking("smtp-password", …)` | none |

- Never store the password in SQLite; tvdash keeps it in plain text and Smart Clock shouldn't.
- Email counts as set up when the host, user, password and To fields are all non-empty, and `leaf_email_alerts` is on.

---

## 9. Email: `crates/app/src/email.rs` (new)

Port tvdash's `email.rs`. It's plain text over SMTP with STARTTLS, with a 20 s timeout. Keep `build(…)` separate, so it can be tested offline.

Dependency in `crates/app/Cargo.toml` (`aws-lc-rs` and `rustls-platform-verifier` are already in the lock file):

```toml
lettre = { version = "0.11", default-features = false, features = ["builder", "smtp-transport", "hostname", "tokio1", "tokio1-rustls", "aws-lc-rs", "rustls-platform-verifier"] }
```

- **Sending:** send on the Leaf runtime, never on the UI thread.
- **SEND TEST EMAIL:** subject `Smart Clock test email`. The body says that Leaf alerts (5 minutes left, charge done) will arrive like this.
- **Status:** `Leaf.email-status` shows `SENT` or `FAILED · <short reason>`.
- **Tests:** a plain-text message builds; a bad address is rejected; sending refuses when email isn't set up.

---

## 10. Build order (commit after each step)

1. `leaf.rs` + tests → `cargo test -p smart-clock leaf`.
2. `leaf_task.rs` polling + the `Leaf` global + Settings URL field. Check the dashboard swap against a running My-Dashboard.
3. Dashboard column (§6.2) and screensaver strip (§6.3).
4. Notice banner (§6.5) and alerts.
5. Takeover + `Pattern::Chime` + Ringer priority (§7).
6. Email (§9) + the rest of the Settings panel (§6.6).
7. `cargo clippy --workspace --all-targets` clean, `cargo fmt`, then update HANDOFF.md's code map and Known issues.

Ask Jason before pushing.

---

## 11. Acceptance checks

Run with `XDG_DATA_HOME=<scratch>` so the real database isn't touched. **The agent can't see the screen:** list the visual checks for Jason instead of claiming they pass.

**Without a real car:** add `--leaf-demo` (dev only), which feeds a fake session into `ChargeState` in place of polling:
- plugged in 3 minutes ago at 34%
- stop time 6 minutes from now
- target 85%
- cold band, 0.1 min per 1%

That runs Started → Soon → Done in about 6 minutes.

- [ ] With no URL, the dashboard shows News and Settings shows `STATUS · OFF`.
- [ ] With a URL and no session, News stays up and the status shows `CONNECTED · UPDATED …`.
- [ ] Charging: the Leaf column replaces News and matches image 2.1. Values update each minute.
- [ ] The idle screen shows the strip (image 2.2), and it drifts and dims with the rest of the screen.
- [ ] The `Started` notice appears once. `Soon` appears once at 5 min left, and an email arrives if email is set up.
- [ ] At the stop time the takeover appears and chimes (image 2.3), and an email arrives. CHARGER OFF closes it, and the column shows the done state.
- [ ] Not dismissed: the chime and the takeover stop after `autostop_min`.
- [ ] An alarm ringing at the same time wins; the Leaf takeover shows after it.
- [ ] Stopping My-Dashboard mid-charge: the warning footer shows within 60 s, and after 15 min News comes back.
- [ ] Restarting the clock mid-charge sends no `Started`. Restarting more than 10 min after done gives no takeover.
- [ ] The light theme looks right everywhere, because only tokens are used.
- [ ] SEND TEST EMAIL works with a Gmail app password. The password is in the keyring and not in `clock.db`.

---

## 12. Decisions (Jason, 2026-12-09)

| Question | Decision |
| --- | --- |
| Should the chime play during night dimming? | Yes, at the normal volume. The charger must go off. |
| Should the stop time be a marker on the day timeline? | Yes (§6.7) |
| Is My-Dashboard local, or Tailscale only? | Tailscale. The URL field takes any `http(s)://host:port`. |
| Should the assistant answer Leaf questions? | No (clock-duties scope) |
| What ends the done state if My-Dashboard never clears the session? | CHARGER OFF, or 1 h after `stop_at` (§4.3) |
| A session that starts with 5 min or less left | Show only `Soon`, not `Started` (§4.5) |
| APP PASSWORD on load | Filled from the keyring (§6.6) |
| Where the Leaf settings save runs | On the Leaf runtime (§6.6) |
| Where tests run | The app builds only on Linux (`oo7`). Pure modules are checked on Windows in a scratch crate; the full build, clippy and tests run on the Fedora machine. |
