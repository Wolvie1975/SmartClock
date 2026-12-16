# Smart Clock: Steam Deck screen build spec

> **Alarms were removed on 2026-12-16** and replaced by day countdowns (a DAYS tab and column). Alarm parts of this document are kept for history only; see [DEVELOPMENT.md](../DEVELOPMENT.md) for the current design.

Build spec for two Steam Deck changes. Read [HANDOFF.md](../HANDOFF.md) and [LAYOUT-SCALING.md](../LAYOUT-SCALING.md) first: their workflow, Slint lessons and `Theme.u` model apply here. Line numbers below are as of commit `d7676b7` on `development`.

| # | Type | Change |
| --- | --- | --- |
| A | Feature | On a Steam Deck, open full-screen on the Deck's own screen by default, not on the external monitor. |
| B | Bug | On the Deck's screen everything except the clock is too small to read. Add a **Deck layout**: its own type sizes and a rearranged dashboard. |

Out of scope:
- Moving the window when a monitor is plugged in or unplugged while the clock is running.
- Touch gestures.
- Changes to the desktop (1920×1080) look: on the desk layout, every size stays exactly as it is now.

---

## 1. What's there today

- `crates/app/src/display.rs` supports `--monitor NAME` and `--monitor internal`, which picks the first output named `eDP*`, `LVDS*` or `DSI*`. With no flag, the compositor chooses the screen, which is the external monitor when the Deck is docked.
- The desktop entry (`data/smart-clock.desktop.in`) has an **Open on Built-in Screen** action. `releases/README.md` tells you to copy the entry and edit its `Exec` line by hand to make that the default.
- Every size is a 1080p value times `Theme.u`, with `Theme.u = min(width / 1920, height / 1080)`, set in `app.slint`.

### Why the text is unreadable (bug B)

On the Deck's 1280×800 screen, `Theme.u = min(0.667, 0.741) = 0.667`. Every size shrinks by a third. The Deck's screen also packs about 2.3 times as many pixels per inch as a desktop monitor, so each pixel is smaller.

| | Pixels per inch | 13u label | 18u body text | Idle clock |
| --- | --- | --- | --- | --- |
| 24-inch 1920×1080 monitor (reference) | ~92 | 13 px = **3.6 mm** | 18 px = 5.0 mm | 480 px = 133 mm |
| Steam Deck LCD, today | ~216 | 8.7 px = **1.0 mm** | 12 px = 1.4 mm | 320 px = 38 mm |
| Steam Deck OLED, today | ~204 | 8.7 px = **1.1 mm** | 12 px = 1.5 mm | 320 px = 40 mm |

The figures are font sizes converted to millimetres at each screen's pixels per inch. Text on the Deck is about a third the physical size of the same text on the monitor. Only the clock is big enough to survive that.

GNOME display scaling doesn't help. If the Deck's screen is set to 150%, the window is 853×533 logical, so `Theme.u` drops to 0.44. The compositor then scales it back up by 1.5, and the physical size comes out the same. Shrinking the 1920×1080 design to fit the window can't fix this. The Deck needs its own sizes.

---

## 2. Feature A: open on the Deck's screen

### 2.1 Detecting a Steam Deck
Read `/sys/class/dmi/id/sys_vendor` and `/sys/class/dmi/id/product_name`. Ignore read errors: treat them as "not a Deck".

- **It's a Steam Deck when** `sys_vendor` is `Valve` **and** a built-in panel (`eDP*`, `LVDS*` or `DSI*`) is among the monitors winit lists.
- **Product names:** the LCD Deck reports `Jupiter` and the OLED Deck reports `Galileo`. Log the product name, but don't require one of these two, so future models still match. Valve hardware with no built-in panel, such as a Steam Machine, is not a Deck.
- **Code:** put the decision in a pure function, `fn is_steam_deck(vendor: &str, has_internal_panel: bool) -> bool`, with unit tests.

The Deck's panel is natively portrait (800×1280) and rotated by the kernel and the compositor. So don't detect the Deck by the monitor's reported size: winit may report either orientation.

### 2.2 Which screen to open on
The first rule that applies wins:

1. The `--monitor NAME` flag, which works as today. New value: `--monitor default` lets the compositor choose, which is today's no-flag behaviour.
2. The **OPEN ON** setting (§4), if it isn't `AUTO`: `STEAM DECK SCREEN` = `internal`, `MAIN SCREEN` = `default`.
3. `AUTO`: on a Steam Deck, `internal`; anywhere else, `default`.

If the chosen built-in panel isn't listed, fall back to the default screen and log the monitor names, as `go_fullscreen` does today. That happens, for example, when the dock is set to "external display only".

Code shape, in `display.rs`:
- `enum Target { Default, Internal, Named(String) }`
- `fn resolve(cli: Option<&str>, setting: OpenOn, deck: bool) -> Target`, pure and tested.
- `go_fullscreen(ui, target, on_placed)`:
  - Report back whether the window landed on a Steam Deck's built-in panel, through a callback called inside the existing `spawn_local` block.
  - Layout selection (§3.1) uses that answer.

### 2.3 Desktop entry and release notes
- `data/smart-clock.desktop.in`: keep **Open on Built-in Screen** and **Open in a Window**. Add a **Open on Main Screen** action with `Exec=@BIN@ --monitor default`. The main `Exec` doesn't change, because AUTO now does the right thing.
- `releases/README.md`, Steam Deck section: replace the `sed` instructions. On a Deck, Smart Clock now opens on the Deck's screen by itself. Use Settings → DISPLAY → OPEN ON, or the **Open on Main Screen** action, to put it on the monitor.

---

## 3. Bug B: the Deck layout

### 3.1 Choosing the layout
Add `in-out property <bool> deck` and `in-out property <float> text-scale: 1.0` to `Theme`. Rust sets both.

| LAYOUT setting | `Theme.deck` is true when |
| --- | --- |
| `AUTO` (default) | the window is full-screen on a Steam Deck's built-in panel (the result of §2.2) |
| `DECK` | always |
| `DESK` | never |

- A new `--layout deck|desk` flag overrides the setting. It's for previews: `smart-clock --windowed --size 1280x800 --layout deck` shows the Deck layout on the desktop.
- Changing LAYOUT or TEXT SIZE in Settings applies right away, with no restart.
- `text-scale` is 1.0 for NORMAL and 1.15 for LARGE. It only affects Deck text tokens; clocks, display numbers and the desk layout ignore it.

### 3.2 The unit
In `app.slint`, the reference frame depends on the layout. On the Deck, 1u is 1px at 1280×800, whatever the GNOME scale:

```slint
function update-unit() {
    Theme.u = Theme.deck
        ? min(self.width / 1280, self.height / 800)
        : min(self.width / 1920, self.height / 1080);
}
init => { self.update-unit(); }
changed width => { self.update-unit(); }
changed height => { self.update-unit(); }
// and when Theme.deck changes (set from Rust): call it from the same Rust code that sets deck,
// or add `changed deck` on a mirrored AppWindow property.
```

### 3.3 Type tokens
Replace each hard-coded `font-size: N * Theme.u` with a role function from `Theme`. On the desk, each function returns `N * u`, so nothing changes there. On the Deck it returns the role's Deck size, times `text-scale` where noted.

```slint
// in Theme
public pure function small(n: float) -> length   { return deck ? 24 * u * text-scale : n * u; } // 14–16
public pure function body(n: float) -> length    { return deck ? 26 * u * text-scale : n * u; } // 17–19
public pure function title(n: float) -> length   { return deck ? 30 * u * text-scale : n * u; } // 20–24
public pure function value(n: float) -> length   { return deck ? 40 * u : n * u; }              // 28–34
public pure function display(n: float) -> length { return deck ? n * 0.75 * u : n * u; }        // 56 and up
```

| Token | Desk | Deck (NORMAL) | Deck on LCD, physical |
| --- | --- | --- | --- |
| `label` | 13u | 24u × text-scale | 2.8 mm (LARGE 3.3 mm) |
| `label-spacing` | 1.5u | 2.5u | |
| `small(n)` | n | 24 | 2.8 mm |
| `body(n)` | n | 26 | 3.1 mm |
| `title(n)` | n | 30 | 3.5 mm |
| `value(n)` | n | 40 | 4.7 mm |
| `display(n)` | n | 0.75 n | |
| `clock-idle` | 480 | 340 | 40 mm |
| `clock-dashboard` | 320 | 140 | |
| `clock-alarm` | 400 | 240 | |
| `countdown` | 560 | 340 | |
| `page-pad` | 48 | 32 | |
| `touch` | 44 | 56 | |

**Every font size to change:**

| File:line | Now | Becomes |
| --- | --- | --- |
| `assistant.slint:60`, `:170` | 16u | `Theme.small(16)` |
| `assistant.slint:324` | 15u | `Theme.small(15)` |
| `assistant.slint:121`, `:155` | 19u | `Theme.body(19)` |
| `assistant.slint:144`, `:254` | 22u | `Theme.title(22)` |
| `assistant.slint:279` | 20u | `Theme.title(20)` |
| `dashboard.slint:138`, `:417` | 15u | `Theme.small(15)` |
| `dashboard.slint:326` | 16u | `Theme.small(16)` |
| `dashboard.slint:71`, `:311` | 18u | `Theme.body(18)` |
| `dashboard.slint:177` | 17u | `Theme.body(17)` |
| `dashboard.slint:262` | 20u | `Theme.title(20)` |
| `dashboard.slint:300` | 22u | `Theme.title(22)` |
| `dashboard.slint:81`, `:124` | 34u | `Theme.value(34)` |
| `settings.slint:96`, `:263` | 24u | `Theme.title(24)` |
| `takeover.slint:28`, `:128`, `:193` | 22u | `Theme.title(22)` |
| `takeover.slint:202`, `:232` | 20u | `Theme.title(20)` |
| `takeover.slint:56` | 28u | `Theme.value(28)` |
| `takeover.slint:67` | `220u` / `countdown` | `Theme.display(220)` / `Theme.countdown` |
| `takeover.slint:147` | 56u | `Theme.display(56)` |
| `takeover.slint:197` | 300u | `Theme.display(300)` |
| `takeover.slint:227` | 120u | `Theme.display(120)` |
| `weather.slint:57`, `:74` | 18u | `Theme.body(18)` |
| `weather.slint:45` | 84u | `Theme.display(84)` |
| `widgets/controls.slint:84` | 14u | `Theme.small(14)` |
| `widgets/news-column.slint:30` | 21u | `Theme.title(21)` |

Leave `widgets/clock-faces.slint` alone. Its faces size themselves from their box, and its labels already use `Theme.label`, which changes with the layout.

Check with `grep -n "font-size: [0-9]" crates/app/ui -r`. Afterwards, no `font-size: <number> * Theme.u` should be left.

### 3.4 Heights that hold text
Bigger text needs taller rows on the Deck. Use `Theme.deck ? <deck> : <desk>` for each of these:

| Where | Desk | Deck |
| --- | --- | --- |
| Column header (`dashboard.slint:35` spacer, header row) | 44 + 12 | 56 + 8 |
| `TimerItem` (`:60`) | 72 | 72 |
| `AlarmItem` (`:113`) | 72 | 72 |
| `ReminderItem` (`:161`) | 64 | 80 (title + date stacked) |
| `CommandBar` (`:281`) | 60 | 64 |
| Settings label column | 130 | 220 |
| Settings input rows | `touch` | `touch` (now 56) |
| `idle.slint:50` (top row) | 24 | 32 |
| `idle.slint:86` (info strip) | 20 | 32, elide |
| Timeline hour labels | `Theme.label` | `Theme.label`, unchanged |

Any text in a fixed-width box must elide (`overflow: elide`) rather than clip or run over.

### 3.5 Screensaver on the Deck (1280×800)
The structure stays the same as on the desk, with the new sizes:
- 32u page padding. The top row is 32u tall, with the date (label) on the left and the week on the right. Drop the time zone on the Deck to save width.
- Clock: `clock-idle` is 340. *(Replaced: the `clock-idle` token is gone; the faces size themselves, see DECK-REDESIGN-AGENT.md §2.4.)* The existing `min(…, room / 3.5)` limit still applies: 1216 / 3.5 = 347, so 340 fits.
- Below the clock: the hairline, a 16u gap, the info strip (label, 32u tall, elided), a 20u gap, then the day timeline with all nine hour labels. At 24u they fit in 1216u.
- Drift and night dimming work as they do now.

### 3.6 Dashboard on the Deck (1280×800)

> **Replaced (2026-12-15)** by [DECK-REDESIGN-AGENT.md](DECK-REDESIGN-AGENT.md) §4: a bigger clock, a slate weather panel, one tabbed panel for Timers / Alarms / Reminders and a separate Leaf panel. News is gone. The text below is kept for history only.
Four columns don't fit at a readable size: at 24u labels, a 304u column holds about 15 characters a line. On the Deck the dashboard is rearranged. The `Dashboard` component chooses with `if Theme.deck:` and `if !Theme.deck:` blocks, so the desk layout code stays as it is.

| Part (top to bottom) | Deck size | Content |
| --- | --- | --- |
| Header | 64u | Same tabs as now, at the label size |
| Gap | 16u | |
| Top row | 232u | Left: date label + clock at `clock-dashboard` (140). Right: **compact weather**, 560u wide (below) |
| Gap | 16u | |
| Sections grid | stretch (~368u) | **2×2 grid**: TIMERS, ALARMS / REMINDERS, NEWS. Each cell is ~600u wide with 16u gaps |
| Gap | 16u | |
| Command bar | 64u | As now |
| Bottom padding | 24u | |

- **Day timeline:** not shown on the Deck dashboard. It stays on the screensaver.
- **Compact weather (560u × 232u):**
  - Tighten padding to `12u` and spacing to `8u` so everything fits inside `232u` at both `NORMAL` and `LARGE`.
  - Top line: `WEATHER · CITY` and `UPDATED …` as labels.
  - Then the temperature at `display(84)` (63u). Beside it, the condition at `title` in accent, and the FEELS/WIND line and the H/L line as labels.
  - Then a hairline and the next **5** hours, not 8: a label above `body` values (omit the `precip` row).
  - The two forecast-day rows are hidden.
- **Each grid cell** keeps its column's header (name, count, + button, now 56u tall) and its Flickable list. The lists already scroll, so nothing is cut off: one to two rows show at once, and the rest scroll.
- **The News cell** shows the stories at `title` / `small` sizes, one or two at a time, and scrolls. Increase `StoryCard` height to `128u` on the Deck so 2-line `LARGE` headlines don't clip.

**Leaf spec (`docs/LEAF-CHARGING-AGENT.md`), if it's built:** on the Deck the Leaf cell replaces the News cell in the grid. It shows the header and the readout row only: % at `display(56)`, then STOP AT and TIME LEFT. It drops the footer line, and the charge bar goes under the readout. A failing poll shows `CAN'T REACH` in the header's right side.

### 3.7 Other screens on the Deck
- **Takeovers** (alarm, timer, and Leaf if built): the same layouts with the Deck tokens. Buttons are at least `touch` (56u) tall. Check that `1:12:34`-style countdowns still fit at `countdown` 340 using the existing fit logic.
- **Settings:** the Flickable already scrolls. Use the new label column width and type sizes. Segmented buttons wrap to a second line if they don't fit.
- **Assistant:** the type tokens only. The layout stays the same. *(Replaced: the Deck Assistant is now one column, see DECK-REDESIGN-AGENT.md §5.3.)*

---

## 4. Settings: new DISPLAY panel

Add a DISPLAY panel above NIGHT DIMMING in `settings.slint`, in the existing panel style. It's saved with SAVE SETTINGS, like the rest.

| Row | Options | Key in `settings` | Default |
| --- | --- | --- | --- |
| OPEN ON | AUTO · STEAM DECK SCREEN · MAIN SCREEN | `display_target` = `auto`, `deck`, `main` | `auto` |
| LAYOUT | AUTO · DESK · DECK | `layout` = `auto`, `desk`, `deck` | `auto` |
| TEXT SIZE | NORMAL · LARGE | `text_size` = `normal`, `large` | `normal` |

Show each choice as the same `TextButton` row used by the clock-face selector, with the selected one in accent. Under the rows, add a muted label: `STEAM DECK DETECTED · ON ITS SCREEN`, `STEAM DECK DETECTED · ON THE MAIN SCREEN`, or `NOT A STEAM DECK`.

- **OPEN ON:** saving it moves the window right away by calling `go_fullscreen` again with the new target. It does nothing in `--windowed` mode.
- **LAYOUT and TEXT SIZE:** these apply right away (§3.1).

The existing `save-settings` callback already takes 11 arguments. Don't add more. Give the DISPLAY panel its own `Display` global with `in-out` properties and a `save()` callback, and call it from the SAVE SETTINGS `TouchArea` after `root.save(…)`. The Leaf spec does the same.

---

## 5. Build order (commit after each step)

1. `display.rs`: `is_steam_deck`, `Target`, `resolve`, `--monitor default`, `--layout`, plus tests. Wire AUTO in `main.rs`. Update the desktop entry and the release README.
2. `Theme`: `deck`, `text-scale`, role functions, Deck token values. `app.slint` unit switch. Rust sets `Theme.deck` from §3.1.
3. Replace every font size (§3.3) and height (§3.4). Check that the desk looks the same: open the 1920×1080 window before and after and compare.
4. Deck screensaver (§3.5).
5. Deck dashboard: compact weather + 2×2 grid (§3.6).
6. Takeovers, Settings, Assistant on the Deck (§3.7).
7. DISPLAY settings panel (§4).
8. `cargo clippy --workspace --all-targets` clean, `cargo fmt`, `cargo test`. Update HANDOFF.md (code map, decisions, known issues), DEVELOPMENT.md's target line, and LAYOUT-SCALING.md with the Deck frame.

Ask Jason before pushing.

---

## 6. Acceptance checks

**The agent can't see either screen:** list the visual checks for Jason instead of claiming they pass. Preview the Deck layout on the desktop with `smart-clock --windowed --size 1280x800 --layout deck`. The physical size can only be checked on the Deck itself.

**On the desktop (nothing may change):**
- [ ] At 1920×1080 the dashboard, screensaver, takeovers, Settings and Assistant look exactly as before.
- [ ] The DISPLAY panel says `NOT A STEAM DECK`. OPEN ON AUTO opens on the same screen as before.

**On the Steam Deck, docked with a monitor:**
- [ ] Launching from the app menu opens full-screen on the Deck's screen, not the monitor.
- [ ] **Open on Main Screen**, or OPEN ON = MAIN SCREEN, puts it on the monitor in the desk layout. Switching back to AUTO moves it back to the Deck in the Deck layout, without a restart.
- [ ] With the dock set to "external display only", it opens on the monitor and logs that the built-in panel wasn't found.
- [ ] From about 70 cm, every label, list item, weather value and button on the dashboard and screensaver reads without leaning in.
- [ ] TEXT SIZE = LARGE makes the text bigger, and nothing overlaps or clips.
- [ ] Dashboard: the 2×2 grid shows all four sections, the lists scroll, and the compact weather shows the current conditions plus 5 hours.
- [ ] The alarm and timer takeovers fit, and their buttons are easy to tap.
- [ ] Settings scrolls, and every row is readable and tappable.
- [ ] Changing GNOME's display scale for the Deck's screen (100% / 125% / 150%) doesn't change how big things look.

**Not docked (Deck only):**
- [ ] It opens on the Deck's screen in the Deck layout.

---

## 7. Open questions (use these defaults; flag them to Jason)

| Question | Default until Jason decides |
| --- | --- |
| Are these Deck type sizes big enough from where the Deck sits? | NORMAL as specced; LARGE as a fallback in Settings |
| On the Deck dashboard, is hiding the day timeline and the 2-day forecast acceptable? | Yes; both stay on the screensaver or are dropped |
| Should the Deck layout also apply to other small screens (an under-1400-px-wide window)? | No; only the Deck or an explicit LAYOUT = DECK |
| When the clock is on the monitor, should the Deck's screen be turned off? | No; out of scope |
