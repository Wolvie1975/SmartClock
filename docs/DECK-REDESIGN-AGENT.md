# Smart Clock: Steam Deck redesign and new clock faces

> **Alarms were removed on 2026-12-16** and replaced by day countdowns (a DAYS tab and column). Alarm parts of this document are kept for history only; see [DEVELOPMENT.md](../DEVELOPMENT.md) for the current design.

Build spec for Jason's coding agent. Written against `development` at `892ab5d` (v0.3.4). Line numbers are from that commit.

Read [HANDOFF.md](../HANDOFF.md), [LAYOUT-SCALING.md](../LAYOUT-SCALING.md) and [STEAM-DECK-AGENT.md](STEAM-DECK-AGENT.md) first. Their workflow and the `Theme.u` / `Theme.deck` model apply here. Where this file and an older doc disagree, this file wins.

| # | Change | Deck | Desktop |
| --- | --- | --- | --- |
| A | Four new clock faces replace all the old ones: **Tide** (default), **Track**, **Hour First**, **Spoken** | Yes | Yes |
| B | Remove News completely | Yes | Yes |
| C | New Deck dashboard: bigger clock, slate weather panel, one tabbed panel for Timers / Alarms / Reminders, separate Leaf panel | Yes | No |
| D | Deck header, Settings face picker, single-column Assistant | Yes | Picker only |

**Out of scope:** the desktop dashboard's column layout, the desktop Assistant, the timer / alarm / Leaf takeovers, the Leaf alerts, and the screensaver's strips and timeline.

**Design canvas:** https://claude.ai/artifact/5SPJ8dP6i7bit8CiKSNjnw (use the Steam Deck boards; ignore I · Tall and the boards titled "Replaced by tabs"). The same screens are in `docs/concepts/`:

| Screen | Image |
| --- | --- |
| Screensaver | `concept-deck-screensaver-{tide,track,hour-first,spoken}.png` |
| Dashboard | `concept-deck-dashboard-timers-tide.png`, `-alarms-hour-first.png`, `-reminders-track.png`, `-spoken.png` |
| Settings, Assistant | `concept-deck-settings.png`, `concept-deck-assistant.png` |
| Today, for comparison | `before-deck-dashboard.png`, `before-deck-assistant.png` |

The images are 1280×800, so on the Deck layout **1u = 1 image pixel**. Measure from them if a number is missing here. Their times, names and temperatures are sample data.

**Decisions from review (2026-12-15):**
- One branch (`feature/clock-refresh`), a commit per build step, one PR into `development`.
- A saved old face id is rewritten to `tide` in the database, so the log line appears once.
- Idle Leaf with no known charge target: leave the `CHARGE TARGET` line out.
- The Deck `ASSISTANT PRIVACY` panel goes at the end of Settings.
- Delete the superseded concept images (`concept-chronograph-*`, `concept-tape-*`, `concept-dot-matrix-*`, `concept-all-faces-dashboard.png`), `SMART-CLOCK-FACES-AGENT-original.md` and `smart-clock-faces-agent.zip`.
- Keep the arcs in `StrokeDigit`; Jason checks curves on the Deck at the end.
- If text clips at TEXT SIZE LARGE in the Deck tabs, rows or weather, shrink it to fit rather than elide.
- The selected dashboard tab lives in the `Dash` global (the dashboard is recreated on each visit), and the Leaf battery animation also stops while a takeover is open.

---

## 1. What's wrong today

Seen by rendering the current UI at 1280×800 with `Theme.deck = true`:

- **Lists:** Timers, Alarms and Reminders each show one row, then cut the next one mid-row.
- **Weather:** the panel is too short, so the hourly temperatures are clipped. Only the hours show.
- **Header:** the tabs sit about 4u higher than the other labels.
- **Assistant:** the input hint runs under SEND and out of its box, and the Privacy column runs off the right edge.
- **Face picker:** the previews are too small to tell apart.

---

## 2. Feature A: the four faces

### 2.1 Face ids and saved settings

| Face | id | Idea |
| --- | --- | --- |
| Tide (default) | `tide` | The panel fills left to right as the hour passes |
| Track | `track` | Seconds run clockwise around the edge |
| Hour First | `hour-first` | Huge hour, smaller minutes in accent |
| Spoken | `spoken` | The time in words |

- In `main.rs`, set `DEFAULT_CLOCK_FACE` to `"tide"`. The list of valid ids is written out twice (lines 104 and 338): replace both with one `const CLOCK_FACES: [&str; 4]`.
- Change the default in `app.slint:64` and `settings.slint:74` to `"tide"` too.
- A saved `digital`, `chronograph`, `split-flap`, `tape` or `dot-matrix` loads as `tide`. The existing "unknown saved face" branch already does this. Log old ids at `info`, not `warn`.
- Delete every old face component from `widgets/clock-faces.slint`, including the dot-matrix glyphs.

### 2.2 Component

Replace `ClockDisplay` with `ClockFace`. It no longer takes a `size`: it fills the box it's given.

```slint
export component ClockFace inherits Rectangle {
    in property <string> face: "tide";
    in property <bool> compact;          // false = screensaver, true = dashboard and Settings
    in property <int> hour;              // 1-12
    in property <int> minute;
    in property <int> second;
    in property <string> ampm;
    in property <string> spoken-hour;    // "TEN"
    in property <string> spoken-minute;  // "FORTY-TWO"
    in property <string> spoken-second;  // "AND EIGHTEEN SECONDS"

    // One design unit. All numbers in 2.4 are multiples of this.
    property <length> k: root.compact
        ? min(root.width / 720, root.height / 300)
        : min(root.width / 1216, root.height / 480);
}
```

- **Design boxes:** full is 1216×480, compact is 720×300. Center the design box in the component if the proportions differ.
- **Every size inside a face uses `k`**, including its text. Don't use `Theme.label` or `Theme.u` in a face, or the Settings previews will break.
- **Colors** come from `Theme`, so dark and light both work:

| Part | Token |
| --- | --- |
| Digits, AM/PM on Tide and Hour First, Tide labels | `text` |
| Accent digits, Tide's edge, lit seconds | `accent-text` (not `accent-fill`, which is too faint on the light theme) |
| Unlit seconds, divider, Tide's border | `line` |
| Tide's fill | `tide-fill`, new: dark `#2A3417`, light `#B3C585` |
| Colon on Track; other secondary text | `muted` |

### 2.3 Digits

Tide, Track and Hour First use drawn digits, not a font: solid strokes that can be taller and heavier than JetBrains Mono. Put this in `widgets/stroke-digit.slint`. It has been compiled and rendered with Slint 1.18.1's software renderer and matches the concept images.

```slint
// One digit drawn as a continuous stroke. No font, no dots, no segments.
export component StrokeDigit inherits Rectangle {
    in property <int> digit;          // 0-9; anything else draws nothing
    in property <length> weight;      // stroke thickness
    in property <color> ink;
    clip: true;                       // trims the ends of 1, 2, 4 and 7 flush with the box

    // Centerline box in px: the outer box inset by half the stroke.
    property <float> i: root.weight / 2px;
    property <float> w: root.width / 1px - 2 * root.i;
    property <float> h: root.height / 1px - 2 * root.i;
    property <float> r: root.w / 2;                              // radius of 0, 2 and the bowls
    property <float> b: 0.42 * root.h;                           // top of the lower bowl
    property <float> q: min(root.r, (root.h - root.b) / 2);      // bowl radius, vertical

    pure function p(x: float, y: float) -> string {
        return x + " " + y + " ";
    }
    pure function arc(sweep: int, ry: float, x: float, y: float) -> string {
        return "A " + root.r + " " + ry + " 0 0 " + sweep + " " + root.p(x, y);
    }
    pure function bowl() -> string {
        return root.arc(1, q, w, b + q) + "L " + root.p(w, h - q) + root.arc(1, q, 0, h - q);
    }
    pure function outline() -> string {
        if (digit == 0) { return "M " + p(0, r) + arc(1, r, w, r) + "L " + p(w, h - r) + arc(1, r, 0, h - r) + "Z"; }
        if (digit == 1) { return "M " + p(0.14 * w, 0.2 * h) + "L " + p(0.62 * w, 0) + "L " + p(0.62 * w, h + i); }
        if (digit == 2) { return "M " + p(0, r) + arc(1, r, w, r) + "C " + p(w, 0.56 * h) + p(0, 0.66 * h) + p(0, h) + "L " + p(w + i, h); }
        if (digit == 3) { return "M " + p(0, 0) + "L " + p(w, 0) + "L " + p(r, b) + bowl(); }
        if (digit == 4) { return "M " + p(0.72 * w, -0.14 * h) + "L " + p(0, 0.7 * h) + "L " + p(w + i, 0.7 * h) + "M " + p(0.76 * w, 0.42 * h) + "L " + p(0.76 * w, h + i); }
        if (digit == 5) { return "M " + p(w, 0) + "L " + p(0, 0) + "L " + p(0, b) + "L " + p(r, b) + bowl(); }
        if (digit == 6) { return "M " + p(w, r) + arc(0, r, 0, r) + "L " + p(0, h - q) + arc(0, q, w, h - q) + "L " + p(w, b + q) + arc(0, q, 0, b + q); }
        if (digit == 7) { return "M " + p(-i, 0) + "L " + p(w, 0) + "L " + p(0.184 * w, 1.2 * h); }
        if (digit == 8) { return "M " + p(r, 0) + arc(1, 0.22 * h, r, 0.44 * h) + arc(1, 0.22 * h, r, 0) + "Z M " + p(r, 0.44 * h) + arc(1, 0.28 * h, r, h) + arc(1, 0.28 * h, r, 0.44 * h) + "Z"; }
        if (digit == 9) { return "M " + p(0, h - r) + arc(0, r, w, h - r) + "L " + p(w, q) + arc(0, q, 0, q) + "L " + p(0, h - b - q) + arc(0, q, w, h - b - q); }
        return "";
    }

    Path {
        width: 100%;
        height: 100%;
        // Slint already insets a Path by half its stroke, so the viewbox is the centerline box.
        viewbox-width: root.w;
        viewbox-height: root.h;
        commands: root.outline();
        stroke: root.ink;
        stroke-width: root.weight;
        stroke-line-join: round;
    }
}
```

> **Keep the viewbox as it is.** Slint insets a `Path` by half its stroke width. With a viewbox the size of the outer box, the digits come out too small and the 4 and 7 stick out.

> **Check the curves on the real renderer.** In the software renderer, the inside of the large curves looks very slightly faceted. If it shows in the app's normal renderer too, replace each arc with cubic curves. Don't change the proportions.

**Laying out HH:MM** (Tide and Track), for digit width `dw` and stroke `sw`:

- Gap between the two digits of a pair: `0.62 × sw`. Space for the colon: `3 × sw`.
- The colon is two `sw × sw` squares, centered in that space, with their centers at 32% and 68% of the digit height.
- Center the whole group. For a one-digit hour, draw no leading zero or blank, and center what's left.
- Digit cells don't change width, so the time doesn't shift when a digit changes.

### 2.4 Measurements

`x` and `y` are from the top left of the design box. A text `y` is the top of a box as tall as its font size, so position text by its center: `y: (Y + size / 2) * k - self.height / 2`. All text is `Theme.mono`.

**Tide.** `p = (minute + second / 60) / 60`

| Part | Full (1216×480) | Compact (720×300) |
| --- | --- | --- |
| Border | 1px around the box | same |
| Fill | `0, 0`, width `p × 1216`, full height | `0, 0`, width `p × 720`, full height |
| Quarter ticks at 25 / 50 / 75% | 2×36 at y 444, `muted` | 2×30 at y 270 |
| Labels `:15` `:30` `:45` | 24, x = tick + 12, y 446 | 24, x = tick + 10, y 270 |
| Edge line, centered on the fill's right edge | 8 wide, y 68 to 428 | 6 wide, y 50 to 262 |
| AM/PM, top left | 32, inset 24 | 28, at x 16, y 14 |
| Seconds `:18`, top right | 32, inset 24, `text` | 28, inset 16, y 14, `text` |
| Digits | y 82, height 326, dw 206, sw 42 | y 58, height 194, dw 130, sw 26 |
| Colon | `text` | `text` |

Draw in this order: fill, ticks and labels, edge line, AM/PM and seconds, digits. The edge line stops short of the top and bottom rows so it never crosses their text. Clip to the box.

**Track.** 60 segments: 20 along the top, 10 down the right, 20 along the bottom, 10 up the left. Second 1 is the first segment right of top center, then clockwise. Segment `n` is lit when `n < second` (counting from 0).

| Part | Full | Compact |
| --- | --- | --- |
| Segment thickness `t`, gap `g` | 14, 8 | 10, 6 |
| Top and bottom segments | `W / 20 - g` long, inset `g / 2` | same |
| Side segments | spread evenly over the height left between top and bottom rows (`H - 2t - g`), so the corners don't touch | same |
| Digits | y 58, height 310, dw 200, sw 42 | y 38, height 194, dw 128, sw 27 |
| AM/PM | 40, centered, y 396, `muted` | 28, centered, y 247, `muted` |

**Hour First**

| Part | Full | Compact |
| --- | --- | --- |
| Hour digits, `text` | x 0, y 4, height 472, dw 296, gap 36, sw 62 | x 0, y 0, height 300, dw 184, gap 22, sw 39 |
| One-digit hour | centered in the same two-digit space | same |
| Divider, 1px | x 680, y 4 to 476 | x 413, full height |
| AM/PM, `text` | 40, x 732, y 4 | 28, x 437, y 0 |
| Seconds `:18`, `muted` | 40, right-aligned to 1216, y 4 | 28, right-aligned to 720, y 0 |
| Minute digits, `accent-text` | x 732, y 86, height 316, dw 224, gap 36, sw 44 | x 437, y 50, height 200, dw 130, gap 23, sw 27 |
| Seconds bar | x 732, y 456, 484×12, lit width `second / 60` | x 437, y 288, 283×12 |

**Spoken**

| Part | Full | Compact |
| --- | --- | --- |
| Hour, weight 500, `text` | 168, x -6, y 24, letter spacing -2 | 98, x -4, y 10, letter spacing -1 |
| Minutes, weight 500, `accent-text` | 168, x -6, y 214, letter spacing -2 | 98, x -4, y 122, letter spacing -1 |
| Seconds, `muted` | 40, x 0, y 420 | 28, x 0, y 254 |
| AM/PM, `text` | 40, right-aligned, y 420 | 28, right-aligned, y 254 |

The font size is fixed, so it doesn't jump each minute. It fits the longest words, such as `TWENTY-SEVEN` (12 characters).

### 2.5 Words for Spoken

Add a pure, tested function to `clock-core`, and push the three strings from the tick in `main.rs`.

| Input | Hour | Minutes | Seconds |
| --- | --- | --- | --- |
| 10:42:18 | `TEN` | `FORTY-TWO` | `AND EIGHTEEN SECONDS` |
| 12:00:00 | `TWELVE` | `O’CLOCK` | `AND ZERO SECONDS` |
| 9:05:01 | `NINE` | `OH FIVE` | `AND ONE SECOND` |
| 3:20:40 | `THREE` | `TWENTY` | `AND FORTY SECONDS` |

Test these four, and check that no hour or minute string is longer than 12 characters for any time of day.

### 2.6 Where the faces go

| Place | Box | Mode |
| --- | --- | --- |
| Screensaver, Deck | 1216×480u | full |
| Screensaver, desktop | 1824×720u | full |
| Dashboard, Deck | 720×300u | compact |
| Dashboard, desktop | 864×360u, where the clock is now, date label above | compact |
| Settings previews | §5.2 | compact |

- **Screensaver** (`idle.slint`): replace `idle-clock-size` with a box as wide as the page inside its padding. Its height is `width × 480 / 1216`, limited to the space between the top row and the Leaf strip. Nothing else on the screensaver changes, including drift and night dimming.
- **Takeovers** draw their own times, so they don't change.

### 2.7 Clean up

Remove what the old faces leave unused, after checking with grep: `hour-tens`, `hour-ones`, `minute-tens`, `minute-ones`, `previous-minute`, `next-minute`, `hour-label`, `minute-label`, and the `clock-idle` and `clock-dashboard` tokens. Remove them from `app`, `idle`, `dashboard`, `settings` and the setters in `main.rs`.

---

## 3. Feature B: remove News

News is already off the screen. `news_task.rs` isn't a module of the app and nothing starts it, so this removes unused code.

| Where | Remove |
| --- | --- |
| `crates/news/` | The whole crate. The workspace uses `crates/*`, so there's no member line to edit |
| `crates/app/src/news_task.rs` | The file |
| `crates/app/ui/widgets/news-column.slint` | The file |
| `state.slint` | `NewsItem` |
| `app.slint` | Its import and export, `news-items`, `news-footer`, `news-offline`, `open-news`, and the bindings at lines 233–236 |
| `dashboard.slint` | The import, the properties at lines 370–373, and the "News" comment |
| `clock-core/src/model.rs` | `CachedNewsStory` |
| `clock-core/src/store.rs` | `news_cache`, `save_news_cache` and their two tests |
| `crates/app/Cargo.toml` | "news" in the description |
| `NEWS-UPDATE.md` | The file |
| Docs | News mentions in `HANDOFF.md`, `DEVELOPMENT.md` (including §12.5), `DEPLOY.md`, `INSTALL.md`, `releases/README.md` |

**Database:** migrations are append-only, so leave migrations 5 and 6 alone. Add a new one at the end:

```sql
DROP TABLE IF EXISTS news_cache;
```

Test that a version 6 database with cached stories upgrades, loses the `news_cache` table, and keeps its alarms, timers, reminders and settings.

---

## 4. Feature C: the Deck dashboard

Everything in this section is inside `if Theme.deck`. The desktop layout stays as it is.

### 4.1 Page layout (1280×800)

| Part | x | y | Size |
| --- | --- | --- | --- |
| Header | 0 | 0 | 1280×64 |
| Clock face, compact | 32 | 80 | 720×300 |
| Weather | 776 | 80 | 472×300 |
| Tabbed panel | 32 | 396 | 800×300 |
| Leaf panel | 848 | 396 | 400×300 |
| Command bar | 32 | 712 | 1216×64 |

The long date label above the clock is gone; the date moves to the header (§5.1).

### 4.2 Weather

The weather panel gets its own slate background so it stands apart from the outlined panels. It has no border.

| Token (new in `Theme`) | Dark | Light |
| --- | --- | --- |
| `weather-bg` | `#1B2E3A` | `#AFC0C9` |
| `weather-band` | `#13222C` | `#A4B7C2` |
| `weather-muted` | `#A9B4B8` | `#39434A` |

Primary text stays `text`, and the condition stays `accent-text`. All text passes 4.5:1 on these colors.

| Part | Position in the panel | Style |
| --- | --- | --- |
| Place | 20, 20 | label, `text`, elide |
| Updated time, such as `10:30 AM` | right, inset 18, y 20 | label, `weather-muted`. Drop the word `UPDATED`; keep `OFFLINE` if set, and let the place elide first |
| Temperature | 18, 62 | 84, weight 300 |
| Condition | 190, 66 | 30, `accent-text`, elide |
| High / low | 190, 110 | label, `text` |
| Feels and wind | 20, 160 | label, `weather-muted` |
| Band | 0, 200, full width × 100 | `weather-band` |
| 4 hours in the band | 118 wide each: hour at y 214, temperature at y 250 | label / 32 |

- **Hours:** show entries 0, 2, 4 and 6 of `Weather.hours`, so it covers the next 8 hours.
- **Humidity** doesn't fit. Add a `details-short` property (feels and wind only) from `weather.rs`, and use it on the Deck.
- **No data yet:** keep today's message, on the slate background.

The desktop weather panel keeps its current look.

### 4.3 Tabbed panel: Timers, Alarms, Reminders

One outlined panel with three tabs. It replaces the three separate lists.

**Tab bar, 74u tall**
- Three tabs, 240u wide, then a 62×56u **+** button at the right end.
- Each tab has two lines: the name and count (`TIMERS 3`), then what's next (`4:12`).
- **Active tab:** no fill, 4u `accent-fill` line on top, name in `accent-text`, second line in `text`, no bottom border.
- **Other tabs:** `panel` fill, name in `text`, second line in `muted`, 1px bottom border.
- The whole tab is the touch target.
- **+** does what the old column's + did for the active tab: it fills the command bar with `timer `, `alarm ` or `remind me to ` and focuses it.

**Second line of each tab**

| Tab | Shows | Otherwise |
| --- | --- | --- |
| Timers | Time left on the running timer that ends first, updated every tick | `PAUSED` if all are paused, `NONE` if empty |
| Alarms | Next enabled alarm: `6:30 AM` if it's today or within 12 hours, else `WED 6:30 AM` | `ALL OFF`, `NONE` |
| Reminders | Next open reminder with a time, same format. `OVERDUE` if one has passed; just the day if it has no time | `NO DATE`, `NONE` |

Counts are the ones shown now: all timers, all alarms, open reminders. Build these strings in `dashboard.rs` (new `Dash` properties `next-timer`, `next-alarm`, `next-reminder`), with unit tests. Update `next-timer` in `tick()` as well as in `try_refresh()`.

**Which tab is open**
- When the dashboard appears (at start, or when the screensaver closes): Timers if any timer is running, otherwise the last tab used.
- Save the last tab the user tapped in the setting `dash_tab` (`timers`, `alarms`, `reminders`). Opening Timers automatically doesn't change it.
- While the dashboard is open, don't switch tabs on its own, with one exception: adding an item from the command bar opens that item's tab.

**Rows:** 75u tall, three visible, and the list scrolls below that. Buttons are 62×54u.

| Row | Left | Right |
| --- | --- | --- |
| Timer | Name (28, sans) over `OF 12 MIN` or `PAUSED` (label) | Time left (44, mono, weight 300), pause / resume, × |
| Alarm | Time (44) and AM/PM, then label over days | On/off switch 80×44, × |
| Reminder | Checkbox 48×48, then text over date. With no date, center the text | × |

- **Timers:** a 3u progress line along the bottom, `accent-fill`, or `muted` when paused. A paused timer's name and time are `muted`.
- **Alarms:** switched-off alarms are `muted`. If an alarm has no label, show the days on one centered line.
- **Reminders:** completed ones keep today's behavior. Drop the `LOCAL` tag on the Deck; keep `GOOGLE` after the date.
- **Empty tab:** keep today's hints, such as `NONE · TRY “TEA TIMER 4M”`.
- All existing callbacks and UNDO stay the same.

### 4.4 Leaf panel

The Leaf keeps its own panel at all times. It's outlined, like the tabbed panel. Text comes from the existing `Leaf` fields unless noted.

| State | Top right | Main | Below |
| --- | --- | --- | --- |
| Charging | `CHARGING`, accent | `pct` at 76, with `pct-sub` (`ESTIMATED`) and `34% → 85%` beside it | Animated battery, `headline` in accent, `line2` |
| Done | `DONE`, accent | `pct` in accent, with `pct-sub` (`REACHED`) beside it | Battery, filled to the target and not moving, `headline` in accent, `line2` |
| Idle | `IDLE` | `Ready to charge` (44, sans), `CHARGE TARGET 85%` in accent | 1px line, then `CONNECTED` and `UPDATED 10:40 AM` on two lines |
| Offline | `OFFLINE` | `Can’t reach My-Dashboard` (30, sans, wraps) | `CHECK THE CONNECTION` |
| Off | `OFF` | `Not set up` (44, sans) | `ADD THE MY-DASHBOARD URL IN SETTINGS`, wraps |

**The battery** replaces the charge bar in this panel. It's 362×76u, at x 18, y 140 in the panel.

| Part | Design |
| --- | --- |
| Shell | 350×76, 3u `text` outline, radius 10, with a 10×28 nub on the right end |
| Charge so far | Solid `accent-fill` from empty to `Leaf.now`. Never moves with the animation, so the real level is always readable |
| Filling | `accent-fill` at 50% opacity. Grows from `Leaf.now` to `Leaf.target` over 2.1 s, fades out over 0.9 s, then repeats |
| Target | 3u `text` line at `Leaf.target` |

- The fill area is inset 8u inside the shell. 0% is its left edge and 100% is its right edge.
- **Run the loop with a `Timer` every 100 ms** that steps a 0 to 1 `phase`. Don't use `animation-tick()`, which redraws at the full frame rate for hours. This approach has been compiled and rendered in Slint 1.18.1.
- The timer runs only while the state is `charging`, the dashboard is showing, and the last poll worked. Otherwise the filling part is hidden and nothing moves.
- With no session (idle, offline, off), don't draw a battery: an empty one would look like 0%.
- Put it in its own component, `LeafBattery`, beside `ChargeBar`. The screensaver strip, the Leaf takeover and the desktop Leaf column keep the bar they have.

```slint
Timer {
    interval: 100ms;
    running: root.charging && root.visible;
    triggered => { root.phase = Math.mod(root.phase + 1 / 30, 1); }   // 3 s loop
}
// filling part
width: inner.width * max(0, root.target - root.now) * min(1, root.phase / 0.7);
opacity: root.phase < 0.7 ? 0.5 : 0.5 * (1 - root.phase) / 0.3;
```

- **Keep `ESTIMATED`.** The percentage is calculated, not read from the car.
- **Don't show a battery level when idle.** My-Dashboard only sends one during a charge.
- **Charge target when idle:** `leaf.rs` already stores `target_pct` but doesn't pass it on. In `display()`, set `out.target` for the idle state too, and add a test.
- If polling fails during a charge, show `CAN’T REACH` at the top right, as now.

### 4.5 Command bar

- Shorter hint: `TIMER 20M · ALARM 7AM · OR ASK ANYTHING`.
- When there's a result, hide the `BUILT-IN · NO AI USED` label on the Deck and elide the result text, so UNDO always fits.
- The answer card still opens above the bar.

---

## 5. Feature D: header, Settings and Assistant

### 5.1 Header (Deck)

- Show the short date, `TUE, 15 DEC`, in place of `SMART CLOCK`. Push a new `date-short` string from Rust.
- Center all labels on the same line, with the active tab's underline on the header's bottom edge. Each tab's touch target is the full 64u height.
- **CLOSE confirmation:** by my measurements, the current sentence is too long for the Deck. On the Deck, hide the tabs while confirming and show `CLOSE? ALARMS WON’T RING` with `CLOSE` and `CANCEL`.

### 5.2 Settings face picker (Deck and desktop)

- Four cards: Tide, Track, Hour First, Spoken. On the Deck, 2×2, each 578×252u. On the desktop, one row of four equal cards about 210u tall.
- Each card has a compact `ClockFace` preview, as large as fits with its 720:300 shape (461×192u on the Deck), and its name centered below.
- **Selected card:** 3u `accent-fill` border, name in `accent-text`.
- Previews show a fixed `10:42:18 AM`, so Settings doesn't redraw every second.
- Title: `CLOCK FACE · DASHBOARD AND SCREENSAVER`. Tapping a card saves right away, as now.

### 5.3 Assistant (Deck)

A single column in place of three. See `concept-deck-assistant.png`.

| Part | Content |
| --- | --- |
| Top row, y 80, 56u tall | `CHATS` button, **+** (new conversation), the title (30, sans, elide), and the LOCAL / CLOUD switch at the right |
| Transcript, y 152 to 696 | Full width. Each message: one label line (`YOU`, or the route) with the time, then the text at 30 (sans). Keeps scrolling to the newest message |
| Action results | Outlined 64u row with the result and UNDO |
| Input, y 712, 64u tall | Hint `ASK, OR TYPE A CLOCK COMMAND`, then SEND or STOP |

- **CHATS** opens the conversation list over the transcript, full width, with the existing open and delete actions and a × to close it. Choosing a conversation closes it.
- **Hint text must never run under the button.** Clip or elide it inside the input.
- **Privacy** moves to a new `ASSISTANT PRIVACY` panel in Settings, shown only on the Deck: the same facts and explanation, without the `THIS CONVERSATION` row. The switch on the Assistant screen already shows that.
- A cloud conversation must still be obvious: keep the CLOUD switch state and the route label on every cloud reply.
- On the Deck, say "this device" instead of "this laptop".

---

## 6. Build order

Commit after each step, and keep the app working at each one.

1. Remove News (§3).
2. `StrokeDigit`, the new `Theme` tokens, and the `Spoken` words with tests.
3. `ClockFace` with all four faces, then the screensaver, desktop dashboard, picker and saved-setting change. Delete the old faces (§2).
4. Deck header and page layout, weather panel (§4.1, §4.2, §5.1).
5. Tabbed panel and its `dashboard.rs` strings (§4.3).
6. Leaf panel (§4.4) and command bar (§4.5).
7. Deck Assistant and the Privacy panel (§5.3).
8. Update `HANDOFF.md`, `DEVELOPMENT.md` and `docs/HANDOFF_Faces.md`. Mark `SMART-CLOCK-FACES-AGENT.md` and the dashboard part of `STEAM-DECK-AGENT.md` (§3.6) as replaced by this file.

Run `cargo fmt`, `cargo clippy --workspace --all-targets` and `cargo test --workspace` before each commit. **Ask Jason before pushing.**

---

## 7. Acceptance checks

Preview the Deck layout on the desktop:

```bash
smart-clock --windowed --size 1280x800 --layout deck
```

**The agent can check**
- [ ] No old face id remains except in the saved-setting handling and its test. No News code remains except migrations 5 and 6 and the new one.
- [ ] A database with `clock_face = tape` opens on Tide.
- [ ] A version 6 database upgrades and keeps its data.
- [ ] Tests pass for the spoken words, the three "next" strings, and the idle Leaf target.

**Jason checks on screen**
- [ ] All four faces at 1:11, 8:08, 10:42, 12:00 and 12:37, on the screensaver and the dashboard.
- [ ] Tide just after the hour and at :59. The edge line never covers AM/PM, the seconds or the quarter labels.
- [ ] Spoken at a :27 and a :37 minute. Nothing is cut off.
- [ ] Both themes, on both screens.
- [ ] Deck with 0, 1, 3 and 5 items in each tab.
- [ ] Every Leaf state. The battery moves only while charging, and stops when the screensaver starts.
- [ ] TEXT SIZE set to LARGE on the Deck. The concepts only show NORMAL, so look for clipped text in the tabs, rows and weather.
- [ ] On the Deck itself, readable from across the room, with smooth curves on the large digits.
- [ ] Desktop: only the clock face, the face picker and the unused News code have changed.
