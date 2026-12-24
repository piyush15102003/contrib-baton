---
name: contrib-baton report
description: A daily, read-only "whose turn is it" page for one open-source contributor.
colors:
  ink: "#ffffff"
  ground: "#000000"
typography:
  display:
    fontFamily: "Departure Mono, Cascadia Mono, ui-monospace, monospace"
    fontSize: "33px"
    fontWeight: 400
    lineHeight: 1
  title:
    fontFamily: "Departure Mono, Cascadia Mono, ui-monospace, monospace"
    fontSize: "22px"
    fontWeight: 400
    lineHeight: 1
  body:
    fontFamily: "Cascadia Mono, Cascadia Code, JetBrains Mono, SF Mono, ui-monospace, Menlo, Consolas, monospace"
    fontSize: "15px"
    fontWeight: 400
    lineHeight: 1.5
    fontFeature: "tnum"
  label:
    fontFamily: "{typography.body.fontFamily}"
    fontSize: "12px"
    fontWeight: 400
    letterSpacing: "0.08em"
rounded:
  none: "0"
spacing:
  row: "14px"
  section: "56px"
  gutter: "32px"
components:
  plate:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ground}"
    padding: "32px 32px 24px"
  flag:
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    padding: "0 6px"
  flag-solid:
    backgroundColor: "{colors.ink}"
    textColor: "{colors.ground}"
---

# Design System: contrib-baton report

## Overview

**Creative North Star: "The Signal Field"**

The report is a data field, not an inbox. Every open PR is one bar on a log time axis, and the page is pure black and pure white with nothing in between. Urgency has no colour. It is carried by three devices only: bar weight (thick = waiting on you, hairline = waiting on them), the dashed 72-hour rule, and inversion (the one inverted plate is the work that is yours).

The page is opened daily on a laptop right after the CLI runs. The reader acts on Your turn first, then glances at what to claim and why it scored. Density is high and the type is set for data; there is no decoration that does not encode a value.

**Key Characteristics:**
- Two values only; light mode is the same page inverted, not a second palette.
- A pixel mono for display, a plain mono for data, tabular figures everywhere.
- 1px rules and bar weight as the only structure; no cards, shadows or radius.
- Exactly one inverted plate per page.

## Colors

Two tokens, swapped by `prefers-color-scheme`: `--ink` and `--ground` (dark is the default: white ink on black ground). Every rule, bar and border uses `currentColor`, so inverting a region inverts everything inside it. Contrast is 21:1 in both modes. No grey, no tint, no accent.

## Typography

- **Display** (Departure Mono, 33px; 22px on mobile): section titles, wait numbers, scores. It is a pixel font on an 11px grid, so keep sizes at multiples of 11 (11 / 22 / 33) or it blurs.
- **Title** (Departure Mono, 22px): the login (h1), the field caption, and header counts.
- **Body** (system mono stack, 15px / 1.5, tabular numbers): PR and issue titles, reasons, policy quotes.
- **Label** (12px, uppercase, 0.08em tracking): column headers, flags, axis ticks, meta lines.

Departure Mono (SIL OFL 1.1, Helena Zhang) is embedded as base64 in the page (`crates/cli/assets/`), because the report fetches nothing (S-57). It has no CJK glyphs, so it is never used for GitHub-supplied text.

## Layout

- Container: max 80rem, 32px gutters (16px under 760px).
- Order is fixed: data header line → wait field → Your turn (plate) → Their turn → Claim now → Repo policies → Could not tell → footer.
- Sections are separated by 56px; table rows by 1px rules with 14px vertical padding.
- Under 760px, tables become stacked blocks (one row = wait number, ref, title, reason, flags); the field shrinks to 6rem and stays full width.

## Elevation & Depth

Flat. There are no shadows at all. Depth is expressed only by inversion: the plate sits "above" the page because it is the opposite value.

## Shapes

Square everything (radius 0). Bars are 1px (theirs) or 6px (yours) wide. Borders are 1px solid; the 72h rule is 1px dashed; a dashed outline means "no data".

## Components

- **Wait field**: absolutely positioned bars on a log axis from 1h to 120d+ (`field_pos` in `render.rs`); ticks at 1h, 1d, 72h (dashed full-height rule), 1w, 30d, 120d+. It has an `aria-label` summary, because the bars are not text.
- **Plate**: the Your turn section only (`SectionView.plate`). It bleeds 32px past the gutter on both sides.
- **Wait cell**: a display number plus a unit (`84` `d`, `39` `h`); `~` prefix when the start time is approximate; the screen-reader text keeps the full "16d 11h".
- **Flag**: a 12px uppercase outlined label. The solid (inverted) variant is reserved for "over 72h" and BAN.
- **Score meter**: five 6px bars in fixed order (task fit, maintainers active, review speed, outside PRs merged, freshness), height = value; a dashed full-height bar = unknown. Always paired with the key line under the Claim now heading, and with the `<details>` breakdown that shows the numbers and evidence.
- **Policy row**: the quoted rule is the largest text in the row, at a 72ch measure; the source file link sits under it.

## Do's and Don'ts

- **Do** encode every new state as bar weight, a rule, or inversion, never as colour.
- **Do** keep one inverted plate per page; a second plate dilutes the only urgency signal.
- **Do** add a key whenever bars encode more than one variable.
- **Don't** add a hero-metric header (big numbers over small labels); the counts belong on the section headings and in the one-line header.
- **Don't** put a kicker or eyebrow label above a heading.
- **Don't** use the pixel face for GitHub-supplied text or at sizes off the 11px grid.
- **Don't** hide overflow on `body` to pass a mobile check; wrap long refs and titles (`overflow-wrap: anywhere`).
