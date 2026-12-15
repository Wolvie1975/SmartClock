# Agent task: rebuild the Chronograph, Tape and Dot matrix clock faces

> **Replaced (2026-12-15).** These faces were removed. Tide, Track, Hour First and Spoken replace every old face; see [DECK-REDESIGN-AGENT.md](DECK-REDESIGN-AGENT.md). The concept images this file names below have been deleted. Kept for history only; do not build from it.

**Repo:** `Wolvie1975/SmartClock` · **Branch:** `development` · **Crate:** `crates/app` (package `smart-clock`)

This document contains everything you need. Do not redesign anything. Copy the code exactly as written.

## Goal

The Chronograph and Tape faces in `crates/app/ui/widgets/clock-faces.slint` are placeholders that don't match the approved concepts. The Dot matrix face is hard to read. Replace that file with the version below and make one small change to `settings.slint`.

**Scope rules**
- Change exactly **two files**: `crates/app/ui/widgets/clock-faces.slint` (replace it completely) and `crates/app/ui/settings.slint` (add one line).
- **No Rust changes.** `ClockDisplay` keeps all of its existing input properties, so `main.rs`, `idle.slint` and `dashboard.slint` need no edits.
- Leave the Digital and Split-flap faces as they are. They're included in the file below unchanged.

## Concept references

The approved concepts are PNG images in `docs/concepts/`. Compare against them in Step 5.

| File | Shows |
|---|---|
| `docs/concepts/concept-chronograph-screensaver.png` | Chronograph, full layout (screensaver, 1920×1080) |
| `docs/concepts/concept-tape-screensaver.png` | Tape, full layout (screensaver) |
| `docs/concepts/concept-dot-matrix-screensaver.png` | Dot matrix, full layout (screensaver) |
| `docs/concepts/concept-all-faces-dashboard.png` | All four faces at dashboard size (the compact layouts) |

The concept boards also show the date header, the info strip and the day timeline. Those already exist in `idle.slint` and are **out of scope**. Compare only the clock area.

The concepts show 10:42:18 AM in the dark theme with the accent `#C6F36B`. The light theme has no concept. Check that it looks like the dark theme with `Theme` colors swapped in.

### Intentional differences from the concept (do not "fix" these)

| Face | Concept | Code (on purpose) | Why |
|---|---|---|---|
| Dot matrix | Dots 34 px with 12 px gaps; unlit dots fully drawn in the hairline color | Dots 30 px with 16 px gaps; unlit dots at 50% (dark) / 65% (light) transparency | The concept version was hard to read on the real screen, especially in the light theme |
| Dot matrix | Slashed zero | Plain zero | The slash made 0 read like 8 at a distance |
| Dot matrix, Tape | Hour always shows two digits | No leading zero for 1–9 o'clock (" 9:42" on Dot matrix, "9" on Tape) | Matches the other faces |
| Split-flap | Four tiles with a colon, AM top right, seconds in a small tile | Unchanged: two tiles, seconds and AM/PM as text | Split-flap is out of scope for this task |
| All | Fixed concept sizes | Scaled to fit the existing `ClockDisplay` box (`3.5 × size` by `1.25 × size`) | Keeps the dashboard layout from `LAYOUT-SCALING.md` unchanged. The screensaver clock is about 12% smaller than the concept board. (The dashboard board's caption says "260 px"; the real dashboard clock is 320u.) |

Anything else that differs noticeably from the concept images is a bug. Report it rather than changing the design.

---

## Step 1: Create a branch

```bash
git checkout development
git pull
git checkout -b fix/clock-faces
```

## Step 2: Replace `crates/app/ui/widgets/clock-faces.slint`

Overwrite the whole file with the contents below. The two long `commands:` strings are precomputed SVG paths for the dial ticks. Copy them exactly and don't reformat or wrap them.

```slint
import { Theme } from "../theme.slint";

// ---------------------------------------------------------------------------
// Dot matrix
// ---------------------------------------------------------------------------

// One 5x7 glyph. Each row is a 5-bit mask, most significant bit = left column.
component DotGlyph inherits Rectangle {
    in property <string> glyph;
    in property <length> dot;
    in property <length> gap;
    in property <color> on;
    in property <color> off;

    property <[int]> rows:
          root.glyph == "0" ? [14, 17, 17, 17, 17, 17, 14]
        : root.glyph == "1" ? [4, 12, 4, 4, 4, 4, 14]
        : root.glyph == "2" ? [14, 17, 1, 2, 4, 8, 31]
        : root.glyph == "3" ? [31, 2, 4, 2, 1, 17, 14]
        : root.glyph == "4" ? [2, 6, 10, 18, 31, 2, 2]
        : root.glyph == "5" ? [31, 16, 30, 1, 1, 17, 14]
        : root.glyph == "6" ? [6, 8, 16, 30, 17, 17, 14]
        : root.glyph == "7" ? [31, 1, 2, 4, 8, 8, 8]
        : root.glyph == "8" ? [14, 17, 17, 14, 17, 17, 14]
        : root.glyph == "9" ? [14, 17, 17, 15, 1, 2, 12]
        : root.glyph == "A" ? [14, 17, 17, 31, 17, 17, 17]
        : root.glyph == "P" ? [30, 17, 17, 30, 16, 16, 16]
        : root.glyph == "M" ? [17, 27, 21, 21, 17, 17, 17]
        : [0, 0, 0, 0, 0, 0, 0];                            // blank

    width: root.dot * 5 + root.gap * 4;
    height: root.dot * 7 + root.gap * 6;

    for i in 35: Rectangle {
        property <int> grow: Math.floor(i / 5);
        property <int> gcol: Math.mod(i, 5);
        x: self.gcol * (root.dot + root.gap);
        y: self.grow * (root.dot + root.gap);
        width: root.dot;
        height: root.dot;
        border-radius: root.dot / 2;
        background: Math.mod(Math.floor(root.rows[self.grow] / Math.pow(2, 4 - self.gcol)), 2) == 1
            ? root.on : root.off;
    }
}

// Concept: four large glyphs (lit = text, unlit = hairline), a two-dot colon,
// then a small column with AM/PM (muted) over the seconds (accent).
// Laid out on a 1438 x 310 concept grid, scaled to fit.
component DotMatrixFace inherits Rectangle {
    in property <string> hour-tens;
    in property <string> hour-ones;
    in property <string> minute-tens;
    in property <string> minute-ones;
    in property <string> ampm;
    in property <int> second;

    property <float> k: min(root.width / 1438px, root.height / 310px);
    property <length> big-dot: 30px * root.k;
    property <length> big-gap: 16px * root.k;
    property <length> small-dot: 12px * root.k;
    property <length> small-gap: 7px * root.k;
    // Readability: dots are a little smaller with wider gaps than the first
    // concept (30/16 instead of 34/12), and unlit dots are faint enough that
    // the lit shape reads first, especially in the light theme.
    property <color> off-big: Theme.line.transparentize(Theme.dark ? 50% : 65%);
    property <color> off-small: Theme.line.transparentize(Theme.dark ? 60% : 75%);

    HorizontalLayout {
        alignment: center;
        spacing: 54px * root.k;

        VerticalLayout {
            alignment: center;
            HorizontalLayout {
                spacing: 54px * root.k;
                // No leading zero for 1-9 o'clock.
                DotGlyph { glyph: root.hour-tens == "0" ? " " : root.hour-tens; dot: root.big-dot; gap: root.big-gap; on: Theme.text; off: root.off-big; }
                DotGlyph { glyph: root.hour-ones; dot: root.big-dot; gap: root.big-gap; on: Theme.text; off: root.off-big; }
                VerticalLayout {
                    alignment: center;
                    spacing: 58px * root.k;
                    for i in 2: Rectangle {
                        width: root.big-dot;
                        height: root.big-dot;
                        border-radius: root.big-dot / 2;
                        background: Theme.muted;
                    }
                }
                DotGlyph { glyph: root.minute-tens; dot: root.big-dot; gap: root.big-gap; on: Theme.text; off: root.off-big; }
                DotGlyph { glyph: root.minute-ones; dot: root.big-dot; gap: root.big-gap; on: Theme.text; off: root.off-big; }
            }
        }

        VerticalLayout {
            alignment: center;
            padding-left: 54px * root.k;
            VerticalLayout {
                alignment: space-between;
                height: 310px * root.k;
                HorizontalLayout {
                    spacing: 28px * root.k;
                    DotGlyph { glyph: root.ampm == "PM" ? "P" : "A"; dot: root.small-dot; gap: root.small-gap; on: Theme.muted; off: root.off-small; }
                    DotGlyph { glyph: "M"; dot: root.small-dot; gap: root.small-gap; on: Theme.muted; off: root.off-small; }
                }
                HorizontalLayout {
                    spacing: 28px * root.k;
                    DotGlyph { glyph: "" + Math.floor(root.second / 10); dot: root.small-dot; gap: root.small-gap; on: Theme.dark ? Theme.accent-fill : Theme.accent-text; off: root.off-small; }
                    DotGlyph { glyph: "" + Math.mod(root.second, 10); dot: root.small-dot; gap: root.small-gap; on: Theme.dark ? Theme.accent-fill : Theme.accent-text; off: root.off-small; }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Chronograph
// ---------------------------------------------------------------------------

// Analog dial drawn on a 680 x 680 viewbox: 60 ticks (12 bold), inset
// 12/3/6/9, hour + minute hands, accent seconds hand with a short tail.
component ChronoDial inherits Rectangle {
    in property <int> hour;
    in property <int> minute;
    in property <int> second;

    property <float> q: root.width / 680px;   // viewbox unit -> px
    property <angle> hour-a: (Math.mod(root.hour, 12) + root.minute / 60) * 30deg;
    property <angle> minute-a: (root.minute + root.second / 60) * 6deg;
    property <angle> second-a: root.second * 6deg;

    height: root.width;

    // Rim
    Rectangle {
        x: 4px * root.q;
        y: 4px * root.q;
        width: 672px * root.q;
        height: 672px * root.q;
        border-radius: self.width / 2;
        border-width: Theme.hairline;
        border-color: Theme.line;
    }
    // Minute ticks
    Path {
        width: root.width;
        height: root.height;
        viewbox-width: 680;
        viewbox-height: 680;
        stroke: Theme.muted;
        stroke-width: max(1px, 1px * root.q);
        commands: "M 374.3 13.8 L 373.2 23.7 M 408.2 19.2 L 406.1 28.9 M 441.4 28.1 L 438.3 37.6 M 473.4 40.4 L 469.3 49.5 M 532.8 74.6 L 526.9 82.7 M 559.5 96.2 L 552.8 103.7 M 583.8 120.5 L 576.3 127.2 M 605.4 147.2 L 597.3 153.1 M 639.6 206.6 L 630.5 210.7 M 651.9 238.6 L 642.4 241.7 M 660.8 271.8 L 651.1 273.9 M 666.2 305.7 L 656.3 306.8 M 666.2 374.3 L 656.3 373.2 M 660.8 408.2 L 651.1 406.1 M 651.9 441.4 L 642.4 438.3 M 639.6 473.4 L 630.5 469.3 M 605.4 532.8 L 597.3 526.9 M 583.8 559.5 L 576.3 552.8 M 559.5 583.8 L 552.8 576.3 M 532.8 605.4 L 526.9 597.3 M 473.4 639.6 L 469.3 630.5 M 441.4 651.9 L 438.3 642.4 M 408.2 660.8 L 406.1 651.1 M 374.3 666.2 L 373.2 656.3 M 305.7 666.2 L 306.8 656.3 M 271.8 660.8 L 273.9 651.1 M 238.6 651.9 L 241.7 642.4 M 206.6 639.6 L 210.7 630.5 M 147.2 605.4 L 153.1 597.3 M 120.5 583.8 L 127.2 576.3 M 96.2 559.5 L 103.7 552.8 M 74.6 532.8 L 82.7 526.9 M 40.4 473.4 L 49.5 469.3 M 28.1 441.4 L 37.6 438.3 M 19.2 408.2 L 28.9 406.1 M 13.8 374.3 L 23.7 373.2 M 13.8 305.7 L 23.7 306.8 M 19.2 271.8 L 28.9 273.9 M 28.1 238.6 L 37.6 241.7 M 40.4 206.6 L 49.5 210.7 M 74.6 147.2 L 82.7 153.1 M 96.2 120.5 L 103.7 127.2 M 120.5 96.2 L 127.2 103.7 M 147.2 74.6 L 153.1 82.7 M 206.6 40.4 L 210.7 49.5 M 238.6 28.1 L 241.7 37.6 M 271.8 19.2 L 273.9 28.9 M 305.7 13.8 L 306.8 23.7";
    }
    // Hour ticks
    Path {
        width: root.width;
        height: root.height;
        viewbox-width: 680;
        viewbox-height: 680;
        stroke: Theme.text;
        stroke-width: max(1px, 2px * root.q);
        commands: "M 340.0 12.0 L 340.0 46.0 M 504.0 55.9 L 487.0 85.4 M 624.1 176.0 L 594.6 193.0 M 668.0 340.0 L 634.0 340.0 M 624.1 504.0 L 594.6 487.0 M 504.0 624.1 L 487.0 594.6 M 340.0 668.0 L 340.0 634.0 M 176.0 624.1 L 193.0 594.6 M 55.9 504.0 L 85.4 487.0 M 12.0 340.0 L 46.0 340.0 M 55.9 176.0 L 85.4 193.0 M 176.0 55.9 L 193.0 85.4";
    }
    // Numerals, centered 256 units from the middle
    for n in 4: Text {
        property <length> cx: (n == 1 ? 596px : n == 3 ? 84px : 340px) * root.q;
        property <length> cy: (n == 0 ? 84px : n == 2 ? 596px : 340px) * root.q;
        x: self.cx - 50px * root.q;
        y: self.cy - 25px * root.q;
        width: 100px * root.q;
        height: 50px * root.q;
        text: n == 0 ? "12" : n == 1 ? "3" : n == 2 ? "6" : "9";
        font-family: Theme.mono;
        font-size: 30px * root.q;
        font-weight: 300;
        color: Theme.text;
        horizontal-alignment: center;
        vertical-alignment: center;
    }
    // Hour hand
    Path {
        width: root.width;
        height: root.height;
        viewbox-width: 680;
        viewbox-height: 680;
        stroke: Theme.text;
        stroke-width: max(2px, 8px * root.q);
        stroke-line-cap: round;
        MoveTo { x: 340; y: 340; }
        LineTo { x: 340 + 168 * Math.sin(root.hour-a); y: 340 - 168 * Math.cos(root.hour-a); }
    }
    // Minute hand
    Path {
        width: root.width;
        height: root.height;
        viewbox-width: 680;
        viewbox-height: 680;
        stroke: Theme.text;
        stroke-width: max(1.5px, 5px * root.q);
        stroke-line-cap: round;
        MoveTo { x: 340; y: 340; }
        LineTo { x: 340 + 262 * Math.sin(root.minute-a); y: 340 - 262 * Math.cos(root.minute-a); }
    }
    // Seconds hand (with tail)
    Path {
        width: root.width;
        height: root.height;
        viewbox-width: 680;
        viewbox-height: 680;
        stroke: Theme.dark ? Theme.accent-fill : Theme.accent-text;
        stroke-width: max(1px, 2px * root.q);
        stroke-line-cap: round;
        MoveTo { x: 340 - 47 * Math.sin(root.second-a); y: 340 + 47 * Math.cos(root.second-a); }
        LineTo { x: 340 + 289 * Math.sin(root.second-a); y: 340 - 289 * Math.cos(root.second-a); }
    }
    // Center cap
    Rectangle {
        x: (340px - 9px) * root.q;
        y: (340px - 9px) * root.q;
        width: 18px * root.q;
        height: 18px * root.q;
        border-radius: self.width / 2;
        background: Theme.accent-fill;
    }
}

// Full (screensaver): dial | rule | LOCAL TIME + big digits + :ss AM.
// Compact (dashboard, thumbnails): dial beside big digits, no rule/label.
component ChronographFace inherits Rectangle {
    in property <bool> compact;
    in property <string> time-hm;
    in property <string> time-ss;
    in property <string> ampm;
    in property <int> hour;
    in property <int> minute;
    in property <int> second;

    // Concept group sizes: full 1536 x 680, compact 790 x 300.
    property <length> gw: root.compact ? 790px : 1536px;
    property <length> gh: root.compact ? 300px : 680px;
    property <float> k: min(root.width / root.gw, root.height / root.gh);
    property <length> ox: (root.width - root.gw * root.k) / 2;
    property <length> oy: (root.height - root.gh * root.k) / 2;
    property <length> dial: root.gh * root.k;

    ChronoDial {
        x: root.ox;
        y: root.oy;
        width: root.dial;
        hour: root.hour;
        minute: root.minute;
        second: root.second;
    }

    if !root.compact: Rectangle {
        x: root.ox + 820px * root.k;
        y: root.oy + 150px * root.k;
        width: Theme.hairline;
        height: 380px * root.k;
        background: Theme.line;
    }

    readout := VerticalLayout {
        x: root.ox + (root.compact ? 340px : 876px) * root.k;
        y: root.oy + (root.dial - self.preferred-height) / 2;
        width: self.preferred-width;
        height: self.preferred-height;
        spacing: 0;

        if !root.compact: Text {
            text: "LOCAL TIME";
            font-family: Theme.mono;
            font-size: Theme.label;
            letter-spacing: Theme.label-spacing;
            color: Theme.muted;
        }
        Text {
            text: root.time-hm;
            font-family: Theme.mono;
            font-size: (root.compact ? 150px : 220px) * root.k;
            font-weight: 300;
            color: Theme.text;
        }
        HorizontalLayout {
            alignment: start;
            spacing: 16px * root.k;
            padding-left: 6px * root.k;
            Text {
                text: ":" + root.time-ss;
                font-family: Theme.mono;
                font-size: (root.compact ? 44px : 64px) * root.k;
                font-weight: 300;
                color: Theme.accent-text;
                vertical-alignment: bottom;
            }
            Text {
                text: root.ampm;
                font-family: Theme.mono;
                font-size: (root.compact ? 30px : 40px) * root.k;
                color: Theme.muted;
                vertical-alignment: bottom;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tape
// ---------------------------------------------------------------------------

// A minute ruler that slides under a fixed accent needle. 30 minutes are
// visible; the scale moves continuously with the seconds. Vertical metrics
// follow the 220 px-tall concept and scale with the ruler's height.
component TapeRuler inherits Rectangle {
    in property <int> minute;
    in property <int> second;
    in property <color> backdrop: Theme.bg;
    in property <length> label-size: 40px * root.r;

    property <float> r: root.height / 220px;
    property <length> per-minute: root.width / 30;
    property <length> mid: root.width / 2;

    clip: true;

    // Baseline
    Rectangle {
        x: 0;
        y: 140px * root.r;
        width: root.width;
        height: Theme.hairline;
        background: Theme.line;
    }

    // Ticks and labels, 20 minutes either side of now.
    for i in 41: slot := Rectangle {
        property <int> off: i - 20;
        property <int> m: Math.mod(root.minute + self.off + 60, 60);
        property <bool> major: Math.mod(self.m, 5) == 0;
        x: root.mid + (self.off - root.second / 60) * root.per-minute;
        y: 0;
        width: 0;
        height: root.height;

        Rectangle {
            x: -self.width / 2;
            y: (slot.major ? 80px : 116px) * root.r;
            width: slot.major ? max(1px, 2px * root.r) : 1px;
            height: (slot.major ? 60px : 24px) * root.r;
            background: slot.major ? Theme.text : Theme.muted;
        }
        if slot.major: Text {
            x: -80px * root.r;
            y: 156px * root.r;
            width: 160px * root.r;
            text: ":" + (slot.m < 10 ? "0" : "") + slot.m;
            font-family: Theme.mono;
            font-size: root.label-size;
            font-weight: 300;
            color: Theme.muted;
            horizontal-alignment: center;
        }
    }

    // Edge fades
    Rectangle {
        x: 0;
        width: root.width * 0.18;
        height: root.height;
        background: @linear-gradient(90deg, root.backdrop 0%, root.backdrop.transparentize(100%) 100%);
    }
    Rectangle {
        x: root.width * 0.82;
        width: root.width * 0.18;
        height: root.height;
        background: @linear-gradient(270deg, root.backdrop 0%, root.backdrop.transparentize(100%) 100%);
    }

    // Fixed needle: square head at the top, line down to just past the baseline.
    // y must be explicit: Slint centers elements that don't set it.
    Rectangle {
        x: root.mid - self.width / 2;
        y: 0;
        width: max(2px, 3px * root.r);
        height: 150px * root.r;
        background: Theme.accent-fill;
    }
    Rectangle {
        x: root.mid - self.width / 2;
        y: 0;
        width: 18px * root.r;
        height: 18px * root.r;
        background: Theme.accent-fill;
    }
}

// Full (screensaver): HOUR column | rule | MINUTE, the ruler, SECONDS bar.
// Compact (dashboard, thumbnails): H:MM with AM and :ss beside it, ruler below.
component TapeFace inherits Rectangle {
    in property <bool> compact;
    in property <string> hour-label;
    in property <string> minute-label;
    in property <string> ampm;
    in property <int> hour;
    in property <int> minute;
    in property <int> second;
    in property <color> backdrop: Theme.bg;

    // Concept group sizes: full 1734 x 600, compact 848 x 360.
    property <length> gw: root.compact ? 848px : 1734px;
    property <length> gh: root.compact ? 360px : 600px;
    property <float> k: min(root.width / root.gw, root.height / root.gh);
    property <length> ox: (root.width - root.gw * root.k) / 2;
    property <length> oy: (root.height - root.gh * root.k) / 2;

    // ---- full ----
    if !root.compact: Rectangle {
        x: root.ox;
        y: root.oy;
        width: root.gw * root.k;
        height: root.gh * root.k;

        // Hour column
        VerticalLayout {
            x: 0;
            y: 0;
            width: 474px * root.k;
            alignment: start;
            spacing: 0;
            Text {
                text: "HOUR";
                font-family: Theme.mono;
                font-size: Theme.label;
                letter-spacing: Theme.label-spacing;
                color: Theme.muted;
            }
            Text {
                text: root.hour;   // no leading zero, like the compact layout
                font-family: Theme.mono;
                font-size: 360px * root.k;
                font-weight: 300;
                color: Theme.text;
            }
            Text {
                text: root.ampm;
                font-family: Theme.mono;
                font-size: 40px * root.k;
                letter-spacing: 4.8px * root.k;
                color: Theme.muted;
            }
        }

        Rectangle {
            x: 474px * root.k;
            width: Theme.hairline;
            height: parent.height;
            background: Theme.line;
        }

        // Minute column
        VerticalLayout {
            x: 554px * root.k;
            y: 0;
            width: 1180px * root.k;
            height: parent.height;
            spacing: 0;
            Text {
                text: "MINUTE";
                font-family: Theme.mono;
                font-size: Theme.label;
                letter-spacing: Theme.label-spacing;
                color: Theme.muted;
            }
            Text {
                text: ":" + root.minute-label;
                font-family: Theme.mono;
                font-size: 150px * root.k;
                font-weight: 300;
                color: Theme.text;
            }
            TapeRuler {
                width: 1180px * root.k;
                height: 220px * root.k;
                minute: root.minute;
                second: root.second;
                backdrop: root.backdrop;
            }
            Rectangle { vertical-stretch: 1; }
            HorizontalLayout {
                spacing: 24px * root.k;
                Text {
                    // Bar starts 160 units into the column, as in the concept.
                    width: 136px * root.k;
                    text: "SECONDS";
                    font-family: Theme.mono;
                    font-size: Theme.label;
                    letter-spacing: Theme.label-spacing;
                    color: Theme.muted;
                    vertical-alignment: center;
                }
                Rectangle {
                    horizontal-stretch: 1;
                    Rectangle {
                        x: 0;
                        y: (parent.height - self.height) / 2;
                        width: parent.width;
                        height: max(2px, 4px * root.k);
                        background: Theme.line;
                    }
                    Rectangle {
                        x: 0;
                        y: (parent.height - self.height) / 2;
                        width: parent.width * root.second / 60;
                        height: max(2px, 4px * root.k);
                        background: Theme.accent-fill;
                    }
                }
            }
            Text {
                text: (root.second < 10 ? "0" : "") + root.second;
                font-family: Theme.mono;
                font-size: 30px * root.k;
                color: Theme.accent-text;
            }
        }
    }

    // ---- compact ----
    if root.compact: VerticalLayout {
        x: root.ox;
        y: root.oy;
        width: root.gw * root.k;
        height: root.gh * root.k;
        alignment: center;
        spacing: 0;

        HorizontalLayout {
            alignment: start;
            spacing: 40px * root.k;
            HorizontalLayout {
                spacing: 0;
                Text { text: root.hour; font-family: Theme.mono; font-size: 170px * root.k; font-weight: 300; color: Theme.text; }
                Text { text: ":"; font-family: Theme.mono; font-size: 170px * root.k; font-weight: 300; color: Theme.muted; }
                Text { text: root.minute-label; font-family: Theme.mono; font-size: 170px * root.k; font-weight: 300; color: Theme.text; }
            }
            VerticalLayout {
                alignment: center;
                spacing: 14px * root.k;
                Text { text: root.ampm; font-family: Theme.mono; font-size: 30px * root.k; color: Theme.muted; }
                Text { text: ":" + (root.second < 10 ? "0" : "") + root.second; font-family: Theme.mono; font-size: 30px * root.k; color: Theme.accent-text; }
            }
        }
        TapeRuler {
            width: 848px * root.k;
            height: 136px * root.k;
            label-size: 24px * root.k;
            minute: root.minute;
            second: root.second;
            backdrop: root.backdrop;
        }
    }
}

// ---------------------------------------------------------------------------
// ClockDisplay: picks the face. Same inputs as before, plus `backdrop`
// (the color behind the clock, used by the Tape edge fades).
// ---------------------------------------------------------------------------

export component ClockDisplay inherits Rectangle {
    in property <string> face: "digital";
    in property <string> time-hm;
    in property <string> time-ss;
    in property <string> ampm;
    in property <string> hour-label;
    in property <string> minute-label;
    in property <string> hour-tens;
    in property <string> hour-ones;
    in property <string> minute-tens;
    in property <string> minute-ones;
    in property <string> previous-minute;   // no longer used by Tape; kept for compatibility
    in property <string> next-minute;       // no longer used by Tape; kept for compatibility
    in property <int> hour;
    in property <int> minute;
    in property <int> second;
    in property <length> size: Theme.clock-dashboard;
    in property <color> backdrop: Theme.bg;
    // Dashboard and Settings thumbnails use the compact layouts; the
    // screensaver (480u) uses the full ones.
    property <bool> compact: root.size < 360 * Theme.u;

    width: size * 3.5;
    height: size * 1.25;
    background: transparent;

    if face == "digital": HorizontalLayout {
        alignment: start;
        spacing: size * 0.06;
        Text {
            text: root.time-hm;
            font-family: Theme.mono;
            font-size: root.size;
            font-weight: 300;
            color: Theme.text;
            vertical-alignment: center;
        }
        VerticalLayout {
            alignment: center;
            spacing: root.size * 0.04;
            Text {
                text: root.ampm;
                font-family: Theme.mono;
                font-size: root.size * 0.16;
                font-weight: 400;
                color: Theme.accent-text;
            }
            Text {
                text: root.time-ss;
                font-family: Theme.mono;
                font-size: root.size * 0.16;
                font-weight: 300;
                color: Theme.muted;
            }
        }
    }

    if face == "chronograph": ChronographFace {
        width: root.width;
        height: root.height;
        compact: root.compact;
        time-hm: root.time-hm;
        time-ss: root.time-ss;
        ampm: root.ampm;
        hour: root.hour;
        minute: root.minute;
        second: root.second;
    }

    if face == "split-flap": HorizontalLayout {
        alignment: center;
        spacing: root.size * 0.06;
        for value in [root.hour-label, root.minute-label]: Rectangle {
            width: root.size * 0.88;
            height: root.size * 0.94;
            border-radius: root.size / 36;
            border-width: Theme.hairline;
            border-color: Theme.line;
            background: Theme.panel;

            Text {
                x: 0;
                y: parent.height / 2 - self.height / 2;
                width: parent.width;
                text: value;
                font-family: Theme.mono;
                font-size: root.size * 0.7;
                font-weight: 300;
                color: Theme.text;
                horizontal-alignment: center;
                vertical-alignment: center;
            }
            Rectangle {
                x: 0;
                y: parent.height / 2 - max(1px, root.size / 240);
                width: parent.width;
                height: max(1px, root.size / 120);
                background: Theme.bg;
                opacity: 0.8;
            }
        }
        Text {
            text: root.time-ss;
            font-family: Theme.mono;
            font-size: root.size * 0.2;
            color: Theme.muted;
            vertical-alignment: center;
        }
        Text {
            text: root.ampm;
            font-family: Theme.mono;
            font-size: root.size * 0.16;
            color: Theme.accent-text;
            vertical-alignment: center;
        }
    }

    if face == "tape": TapeFace {
        width: root.width;
        height: root.height;
        compact: root.compact;
        hour-label: root.hour-label;
        minute-label: root.minute-label;
        ampm: root.ampm;
        hour: root.hour;
        minute: root.minute;
        second: root.second;
        backdrop: root.backdrop;
    }

    if face == "dot-matrix": DotMatrixFace {
        width: root.width;
        height: root.height;
        hour-tens: root.hour-tens;
        hour-ones: root.hour-ones;
        minute-tens: root.minute-tens;
        minute-ones: root.minute-ones;
        ampm: root.ampm;
        second: root.second;
    }
}
```

## Step 3: Edit `crates/app/ui/settings.slint`

Find the `ClockDisplay` used in the clock-face picker card. It's the one with `size: 36 * Theme.u;`. Add a `backdrop` line right after `size`:

```slint
                    second: 56;
                    size: 36 * Theme.u;
                    backdrop: root.selected ? Theme.panel : Theme.bg;   // ← add this line
```

`root.selected` already exists in that component. This makes the Tape face's edge fades match the card background.

## Step 4: Build and run

```bash
cargo build -p smart-clock
cargo run -p smart-clock
```

The Slint UI compiles at build time, so any error appears during `cargo build`. Expected result: no errors and no new warnings.

**Building on Windows:** `smart-clock` doesn't build on Windows. The `oo7` dependency pulls in `ashpd`, which is Linux-only. This happens before and after this change. Build on the Linux target, or check only the UI by compiling `crates/app/ui/app.slint` with `slint-build = "=1.18.1"` in a scratch crate.

**If the build fails, check these first:**

| Error | Cause | Fix |
|---|---|---|
| `Cannot override property 'row'` / `'col'` | The built-in grid property names were used | The file uses `grow` / `gcol`. Check that the file was copied exactly |
| `does not have a property 'backdrop'` | Step 3 was applied but Step 2 wasn't | Replace `clock-faces.slint` first |
| Parse error near `commands:` | A tick path string was wrapped or cut off | Re-copy those two lines whole |
| Unknown property `stroke-line-cap` | The Slint version is older than 1.18 | `crates/app/Cargo.toml` should already have `slint = "1.18.1"`. Run `cargo update -p slint` |

## Step 5: Verify visually

Compare against the concept images (see **Concept references**). Switch faces in **Settings → Appearance**. Check each face on the **screensaver** (let the app go idle, or force idle) and on the **dashboard**, in **both dark and light** themes.

### Chronograph
- [ ] The dial has 60 ticks: 12 longer, brighter hour ticks and 48 short, muted minute ticks
- [ ] 12 / 3 / 6 / 9 sit **inside** the rim, not on it
- [ ] Hour and minute hands are in the text color with rounded ends. The seconds hand is the accent color, has a short tail past the center and ticks every second
- [ ] **Screensaver:** dial on the left, a thin vertical rule, then **LOCAL TIME**, large digits, and `:ss` (accent) with `AM`/`PM` (muted) underneath
- [ ] **Dashboard:** dial beside large digits, with no rule and no label
- [ ] The hands show the right time (for example, at 10:42 the hour hand is between 10 and 11)

### Tape
- [ ] **Screensaver:** HOUR column (big hour number, AM/PM under it), a vertical rule, then a MINUTE column (`:MM`), the ruler, and a **SECONDS** bar with the number under it
- [ ] **Dashboard:** `H:MM` with a muted colon, AM/PM and `:ss` to its right, and the ruler underneath
- [ ] The ruler shows about 30 minutes, with a tall labeled tick every 5 minutes (`:30`, `:35`, …) and short ticks in between
- [ ] The accent needle stays fixed in the center: square head at the top of the ruler, line down to just past the baseline, not crossing the labels
- [ ] The scale steps left a little each second, with no jump at the top of the minute
- [ ] Both edges fade into the background, and the fade matches the card color in the Settings thumbnail
- [ ] The seconds bar fills from the **left** edge

### Dot matrix
- [ ] Lit dots use the text color (white in dark, near-black in light) and unlit dots are faint. Digits are easy to read from across the room in **both** themes
- [ ] There's clear space between digits, and the colon is two muted gray dots
- [ ] From 1 to 9 o'clock, the hour has no leading zero (the left position is blank)
- [ ] A small AM/PM (muted) appears top right, with small seconds (accent) under it that update every second
- [ ] Digit shapes are correct for 0–9. Check a few times, or temporarily set the clock

### All faces
- [ ] Night dimming still works on the screensaver (the overlay is separate, so nothing should change)
- [ ] Digital and Split-flap look exactly the same as before
- [ ] The dashboard layout doesn't shift, and the weather panel still sits where `LAYOUT-SCALING.md` puts it. The `ClockDisplay` box size is unchanged

## Step 6: Commit

```bash
git add crates/app/ui/widgets/clock-faces.slint crates/app/ui/settings.slint
git commit -m "Rebuild Chronograph, Tape and Dot matrix faces to match concepts"
```

---

## Reference: how the new code is organized

| Piece | Purpose |
|---|---|
| `ClockDisplay` | Public component, same API as before plus `backdrop`. Picks a face. Sets `compact` when `size < 360u`: the dashboard and thumbnails use compact, and the screensaver (480u) uses full |
| `ChronoDial` | Dial on a 680×680 viewbox. Ticks are static `Path` commands. Hands are `Path`s with `MoveTo`/`LineTo` computed from `Math.sin`/`Math.cos` |
| `ChronographFace` | Lays out the dial and the readout on the concept grid (full 1536×680, compact 790×300), scaled to fit the box |
| `TapeRuler` | A clipped ruler with 41 tick slots (±20 minutes around now), offset by `second / 60`. It has edge-fade gradients and a fixed needle |
| `TapeFace` | Full layout (1734×600 grid) and compact layout (848×360 grid) |
| `DotGlyph` | A 5×7 glyph, rows stored as 5-bit masks. Supports `0`–`9`, `A`, `P`, `M`, and blank |
| `DotMatrixFace` | Four large glyphs and a colon, plus small AM/PM and seconds. Laid out on a 1438×310 grid |

All faces use only `Theme` colors, so the light and dark themes work without extra code.

**Inputs that are no longer used:** `previous-minute` and `next-minute`. They're still declared so the existing bindings in `idle.slint`, `dashboard.slint` and `settings.slint` compile. They can be removed later along with their setters in `main.rs`, but that isn't part of this task.
