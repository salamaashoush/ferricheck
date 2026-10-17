# ferricheck design system

The rules every page of the web app follows. `audit.md` lists what was wrong
before this existed; `research.md` holds the measurements from other products
and systems that the numbers here come from. When a page needs something this
document does not cover, extend this document first and the page second.

## Principles

1. **Status first.** The first thing on every monitoring page answers "is
   anything broken, and where". Status sits before the title on detail pages,
   in the first column of lists, and as a one-line summary at the top of the
   overview. Nothing decorative competes with it.
2. **Calm until something breaks.** A healthy page is neutral: grey type, thin
   lines, quiet green. Red and amber are reserved for things that need a human,
   so when they appear they are the loudest thing on screen. A passing check
   never uses a filled colour block, an animation, or bold red-green charts.
3. **Scannable at a glance, exact on inspection.** Lists are dense and aligned
   so the eye runs down a column: numbers right-aligned in tabular figures,
   one row height, one status vocabulary. Exact values (absolute time, raw
   status code, run ID) are one hover or one click away, never hidden.
4. **One way to do each thing.** One header, one table, one filter bar, one
   empty state, one way to confirm a destructive action. A page that needs a
   variation gets it from a prop on the shared component, not from local
   classes.
5. **Words over chrome.** A sentence that says what happened ("Response time
   above 2 s in Frankfurt and Singapore") beats an icon, a colour and a badge.
   Copy is specific, sentence case, and names the object.

## Visual language

Flat surfaces separated by 1px lines, in the lineage of Linear and Vercel.
Sections are a heading over a bordered table or strip, not a card. Text is
13px, controls 32px, table rows 40px. The sidebar sits on the page
background and a 48px top bar carries the breadcrumb. Stats share one
bordered strip divided into cells. Status is a dot and a coloured label.
Healthy uptime bars are a quiet green so failures stand out. Indigo appears
only on the primary button, focus, selection and links.

A panel-based alternative (tinted canvas, raised cards, an inverted sidebar,
14px text, tinted pills) was mocked and rejected: it spends colour on
healthy state and fits fewer rows on a screen.

## Tokens

All tokens are CSS custom properties in `web/src/styles.css`, defined for
`:root` and `.dark`, and mapped into Tailwind v4 with `@theme inline` so they
are used as utilities (`bg-panel`, `text-fg-muted`, `border-line`). The shadcn
variables (`--background`, `--card`, `--muted-foreground`, `--border`, ...)
are kept and pointed at these tokens, so primitives from the registry render
in the system without edits.

### Colour roles

Neutrals are an OKLCH ramp at hue 270 with chroma 0.001 to 0.016, so greys sit
beside indigo without reading blue. Roles follow Radix step semantics.

- `bg`: page background (Radix 1).
- `panel`: tables, strips, cards, inputs (Radix 1 to 2; white in light).
- `sunken`: table header band, code blocks, insets.
- `subtle`: hover and selected row background, segmented control thumb
  (Radix 3 to 4).
- `line`: dividers and container borders (Radix 6).
- `line-strong`: chart cursor, emphasised separators (Radix 7).
- `ctrl`: input and outline-button borders (Radix 7 to 8).
- `fg`: primary text (Radix 12).
- `fg-muted`: secondary text, descriptions, table cells that are not the
  record's name (Radix 11).
- `fg-subtle`: tertiary text: table headers, timestamps, axis labels, hints.
  Never below 4.5:1 on any surface it sits on.
- `accent`: indigo, the brand. Primary button fill, focus ring, selected nav,
  links (`accent-text`), first chart series. Never a status colour.
- Status, each with a solid (dots, bars, chart marks), a text colour, and a
  soft background with its strong text for pills and banners:
  - `ok` green: passing, passed, resolved, operational.
  - `warn` amber: degraded, acknowledged.
  - `bad` red: failing, failed, open incident, outage, destructive.
  - `info` blue: running, queued, exploring (AI drafts), scheduled
    maintenance.
  - `neutral` grey: paused, pending, unknown, no data.

Incident lifecycle maps to the same five: open is `bad`, acknowledged is
`warn`, resolved is `ok`. That is deliberate: an acknowledged incident is
still a problem, just an owned one.

### Values

| Role | Light | Dark |
|---|---|---|
| bg | `oklch(0.995 0.001 270)` | `oklch(0.155 0.004 270)` |
| panel | `oklch(1 0 0)` | `oklch(0.175 0.005 270)` |
| sunken | `oklch(0.982 0.002 270)` | `oklch(0.14 0.004 270)` |
| subtle | `oklch(0.973 0.003 270)` | `oklch(0.21 0.006 270)` |
| line | `oklch(0.922 0.004 270)` | `oklch(0.26 0.007 270)` |
| ctrl | `oklch(0.82 0.007 270)` | `oklch(0.36 0.01 270)` |
| fg | `oklch(0.21 0.006 270)` | `oklch(0.95 0.003 270)` |
| fg-muted | `oklch(0.46 0.012 270)` | `oklch(0.76 0.01 270)` |
| fg-subtle | `oklch(0.535 0.012 270)` | `oklch(0.64 0.012 270)` |
| accent | `oklch(0.51 0.22 274)` | `oklch(0.55 0.2 274)` |
| accent-text | `oklch(0.46 0.2 274)` | `oklch(0.76 0.13 274)` |
| ok / text | `oklch(0.62 0.15 152)` / `oklch(0.5 0.13 152)` | `oklch(0.7 0.16 152)` / `oklch(0.76 0.15 152)` |
| warn / text | `oklch(0.68 0.16 58)` / `oklch(0.53 0.13 58)` | `oklch(0.78 0.15 70)` / `oklch(0.82 0.14 75)` |
| bad / text | `oklch(0.6 0.21 25)` / `oklch(0.53 0.2 25)` | `oklch(0.66 0.2 25)` / `oklch(0.74 0.16 25)` |
| uptime ok | `oklch(0.72 0.13 152)` | `oklch(0.5 0.11 152)` |
| no data | `oklch(0.93 0.004 270)` | `oklch(0.25 0.006 270)` |

### Measured contrast

WCAG 2.2 ratios, computed from the OKLCH values (sRGB, clipped) by
`web/scripts/contrast.ts` in CI once the tokens land; the numbers below are
from the same formula. Text needs 4.5:1, large text and meaningful graphics
3:1.

Light: fg on bg 17.47, fg-muted 7.03, fg-subtle on bg 5.10 and on
subtle 4.78, accent-text on panel 7.66, white on accent 6.05, status text on
panel ok 5.64 / warn 5.50 / bad 5.86, status solids on panel ok 3.41 / warn
3.02 / bad 4.38 / neutral 3.24. Dark: fg 16.89, fg-muted 9.10, fg-subtle 5.81
(5.26 on subtle), accent-text 8.61, white on accent 5.01, status text 9.37 /
10.67 / 7.66, solids 7.59 / 9.23 / 5.55 / 3.91.

Known exceptions, accepted on purpose:

- Dividers (`line`, about 1.25:1) and input borders (`ctrl`, 1.5 to 1.75:1)
  are below 3:1, as in Geist, Primer and Linear. Inputs are never identified
  by their border alone: every input has a visible label, and focus draws a
  ring at 5:1 or more.
- The quiet healthy uptime bar is 2.35:1 in light. The bar's state
  is also given as text (the uptime percentage beside it, and the tooltip and
  accessible label per day), and the colours that need attention, degraded
  and failing, are 3.02:1 and 4.38:1.

The old dark primary (white on `oklch(0.63 0.19 274)`, 3.56:1) is replaced by
`oklch(0.55 0.2 274)` at 5.01:1. The old light warning (2.24:1) is replaced
by `oklch(0.68 0.16 58)` at 3.02:1 for marks and `oklch(0.53 0.13 58)` at
5.50:1 for text.

### Chart palette

Charts use semantic colours when the series is a status (passed, degraded,
failed) and the categorical palette otherwise. The categorical palette leaves
out amber and orange so no series reads as degraded. In order, with measured
contrast on panel (light, dark):

1. indigo, the accent: `oklch(0.51 0.22 274)` 6.22, `oklch(0.68 0.17 274)` 6.35
2. teal: `oklch(0.58 0.11 186)` 4.00, `oklch(0.72 0.12 186)` 8.07
3. violet: `oklch(0.56 0.18 300)` 5.05, `oklch(0.68 0.16 300)` 6.20
4. sky: `oklch(0.6 0.13 237)` 3.87, `oklch(0.72 0.12 237)` 7.79
5. pink: `oklch(0.6 0.19 345)` 4.37, `oklch(0.72 0.16 345)` 7.08
Percentiles of one metric share a hue: p50 solid, p95 dashed (`4 3`). A
threshold or budget is a dashed `bad` reference line. Passed bars use the
quiet uptime green so a healthy chart stays calm.

### Type

Geist Variable for UI, Geist Mono Variable for code, IDs, URLs, status codes
and request targets. Weights 400, 500 and 600 only. `tabular-nums` on every
number in a table, stat, chart tooltip or timer.

| Token | Size, weight | Use |
|---|---|---|
| `text-title` | 20/28, 600, -0.01em | Page `h1`. One per page. |
| `text-heading` | 14/20, 600 | Section headings (`h2`). |
| `text-body` | 13/20, 400 | Default UI text, table cells, controls, form labels (500). |
| `text-prose` | 14/22, 400 | Descriptions and help paragraphs over one line. |
| `text-label` | 12/16, 500 | Table headers, stat labels, nav group labels. |
| `text-meta` | 12/16, 400 | Timestamps, hints under fields; axis ticks at 11. |
| `text-stat` | 24/32, 600, -0.02em | Stat values. |
| `text-mono` | 12/16 | Inline code, IDs, URLs. Code blocks 12/20. |

Nothing in the app is larger than `text-stat`, which the public status page
title also uses. Arbitrary sizes (`text-[11px]`) are not allowed outside
chart internals.

### Spacing

4px base. The working set is 4, 8, 12, 16, 24, 32, 48 (Tailwind 1, 2, 3, 4, 6,
8, 12). 2 and 6 only inside components (badge padding, icon gaps).

- Page padding: 16 on mobile, 32 at `md` and up.
- Header to first content: 24.
- Between sections: 32. Between a section heading and its content: 12.
- Between items in a grid: 16.
- Inside a bordered container: 16 horizontal, 12 to 16 vertical.
- Toolbar gaps: 8.

### Control sizes, radii, shadows

- Controls: `sm` 28, `md` 32 (default), `lg` 36. Inputs,
  selects, buttons and segmented controls on one row are the same height,
  always. Icon buttons are square at the same height.
- Radii: `--radius-sm` 4 (badges, bars), `--radius-md` 6 (controls),
  `--radius-lg` 8 (tables, strips, popovers), `--radius-xl` 12 (dialogs).
  Pills are full.
- Shadows: none on in-page surfaces.
  Popovers, menus and dialogs use `--shadow-overlay`
  (`0 8px 24px -6px oklch(0.2 0.02 270 / 0.16), 0 0 0 1px line`). Dark mode
  separates layers by lightness and a 1px line, not shadow.

### Motion

- `--duration-fast` 120ms (hover, press, toggle), `--duration-base` 200ms
  (popover, accordion, tab indicator), `--duration-slow` 300ms (sheet,
  dialog). Easing `cubic-bezier(0.2, 0, 0, 1)` in, linear for opacity out.
- Nothing loops except a spinner inside a busy button and the live indicator
  (one 2s pulse on the "Live" dot in the top bar). Status dots do not ping.
- `prefers-reduced-motion` removes transforms and keeps opacity.

### Z layers

`--z-base` 0, `--z-sticky` 10 (table headers, sticky action bars), `--z-header`
20 (app top bar), `--z-popover` 40 (menus, selects, tooltips), `--z-overlay`
50 (dialog, sheet, command menu), `--z-toast` 60.

## Layout

### App shell

- Sidebar: 232px on `bg` with a right `line`. Collapses
  to a sheet below `md`. Order: organization switcher; Monitor (Overview,
  Checks, Incidents, Runs, AI drafts); Communicate (Status pages,
  Maintenance); at the bottom Settings (one entry for all settings pages) and
  the account menu. The incidents count shows only when non-zero, in `bad`.
- Top bar: 48px, sticky, breadcrumb on the left (organization is implied,
  the first crumb is the section), search and the live indicator on the right.
- Content container: one width for every app page, `max-w-[1200px]`, centred in the space right of the sidebar, padding as
  above. The left edge of the title never moves between pages.
- Narrow content (forms, settings sections, incident timelines) is
  constrained inside the container to `max-w-[720px]`, left-aligned with the
  title, never centred on its own.

### Templates

Every route renders one of these. A route that fits none is a gap in this
document.

**Dashboard** (overview): PageHeader; status summary banner (only when
something is wrong; when all is well a single quiet line "All 7 checks
passing"); StatStrip of four; sections: Incidents (open and recent), Checks
(DataTable with uptime bars), Runs chart.

**List** (checks, incidents, runs, AI drafts, status pages, maintenance):
PageHeader with at most one primary action; Toolbar (search left, status
segmented filter, selects, view options right); DataTable; pagination. Empty,
filtered-empty, loading and error states are the DataTable's own.

**Detail** (check, incident, run, draft): breadcrumb; PageHeader with status
lead and meta row; InlineAlert for the one thing that needs attention (open
incident, muted, failed run); Tabs flush under the header when the object has
more than one view (check: Overview, Runs, Definition, Alerts), with the time
range control on the tab row's right; StatStrip; sections. Incident and run
detail use a two-column body (content and a 300px metadata rail) at `lg`.

**Form / Editor** (check new and edit, status page editor, maintenance window,
AI draft): PageHeader, then FormSections. Each section is a heading, a
one-line description and fields in a 720px column. Secondary panels (Try it,
preview) sit in a right column at `xl`, sticky under the header. A sticky
ActionBar at the bottom of the viewport holds Cancel and the primary action.
Edit forms show it once the form is dirty; create forms show it always.

**Settings** (general, members, alerts, locations, secrets, API keys, usage,
audit, account): PageHeader "Settings"; a 200px SettingsNav on the left
(Organization: General, Members, Alerts, Locations, Secrets, API keys, Usage,
Audit log; You: Account); content on the right as FormSections and
DataTables in the 720px column (audit and alert deliveries may use the full
width for their tables). Below `md` the nav becomes a select at the top.

**Public status page**: no app chrome; 720px column; brand title and
description; overall status banner; components grouped, each with UptimeBars
(90 days) and uptime percentage; notices and past incidents as a Timeline;
footer "Monitored by ferricheck" and last updated time.

**Auth**: the split screen from bd36f88, form column top third rather than
vertically centred so short forms do not float; showcase uses the app's own
components at real sizes.

## Components

App components live in `web/src/components/app`. Primitives come from the
shadcn registry into `web/src/components/ui` with `bunx --bun shadcn@latest
add <name>` (dry-run first); app components compose them. A page never styles
a primitive with layout or colour classes that a component prop could carry.

- **PageHeader**: `title`, `lead` (status dot or icon), `badge`, `meta`
  (array, rendered with 12px gaps, no separator dots), `description`,
  `actions`, `tabs`. Actions: at most one primary, then outline buttons, then
  an overflow menu. On mobile actions wrap under the title; the title wraps,
  never truncates.
- **Breadcrumb**: section, then object, in the top bar. Set by the route
  through PageHeader, not by hand.
- **Section**: `title`, `description`, `actions` (right of the heading),
  children. The only way to put a heading above a block.
- **StatStrip / Stat**: label, value, optional `sub` line, optional
  sparkline, `tone` only for `bad` or `warn` when the value itself is the
  problem (uptime below target, p95 over budget). Two values never share one
  stat. Rendered as one bordered strip with dividers, two-up on mobile.
- **DataTable**: wraps shadcn `Table` with TanStack Table.
  - Columns take `align: "end"` for numbers, `hideBelow: "md"` and `mono`.
  - `rowHref` makes the whole row a link. An `<a>` in the primary cell is
    stretched over the row, so keyboard, middle-click and screen readers all
    work.
  - `density` is `default` (40px rows) or `compact` (32px).
  - Sorting sets `aria-sort`. The header is sticky.
  - `loading` renders skeleton rows of the final height. `empty` and `error`
    are slots.
  - Pagination is by cursor: "Load more" with a "Showing 25" count.
  - Headers are `text-label` in `fg-subtle`, sentence case. Numbers are
    right-aligned, tabular, with units. Empty cells are blank. There is at
    most one row action column, last, with no header.
- **Toolbar / FilterBar**: search (min 240px, `/` focuses it), then
  StatusFilter, then selects, then a right-aligned slot. Wraps on mobile;
  never overflows. Filters live in the URL search params.
- **StatusFilter**: the one segmented control for status subsets, items with
  counts ("Failing 2"), order All, Failing, Degraded, Passing, Paused (or
  Open, Acknowledged, Resolved, All for incidents, where Open is first because
  it is the default).
- **SegmentedControl**: for mutually exclusive views and time ranges (24h,
  7d, 30d, 90d). Same height as buttons. Built on shadcn `toggle-group`.
- **StatusDot**: 8px circle (10px as a title lead), colour from the status
  map, no animation, `aria-hidden` when a label is beside it.
- **StatusBadge**: dot plus label in the status text colour.
  Always carries text. Labels come from one map in `status.tsx`.
- **UptimeBars**: one bar per day (90 on detail and status pages, 30 in
  lists), flexing to the width with a 2px gap, 32px tall on detail and status
  pages, 16px in tables, 2px radius. Colours: ok, warn, bad, no data (never
  green for no data). Each bar has a tooltip with the date, status, uptime
  percentage and incident count, and the group has an accessible summary
  ("99.71% uptime over 90 days, 2 days with failures").
- **Sparkline**: inline SVG, 1.25px stroke, `fg-subtle`,
  no axes. Only for latency or volume trends, never for uptime.
- **Chart**: wrappers around shadcn `chart` (recharts): `LatencyChart`
  (p50 solid, p95 dashed, optional budget line), `RunsChart` (stacked passed,
  degraded, failed bars with a max bar width of 12px), `VitalsChart`. Three
  to four horizontal gridlines, no vertical ones, y-axis units in one unit per
  axis, x labels sparse, tooltip with absolute time and tabular values,
  legend in the Section's actions slot.
- **EmptyState**: icon tile (20px lucide icon in a 40px `subtle` square),
  title, one sentence, one primary action, optional link. Variants: `first`
  (nothing exists yet; names the action that creates the first one),
  `filtered` (quotes the query, offers "Clear filters"), `inline` (one line
  inside a section, for secondary lists).
- **Skeleton**: shaped like the content it replaces (table rows at row height,
  stat values at stat height, a chart box at chart height), shown after a
  200ms delay. Every template has its own skeleton as the route's
  `pendingComponent`.
- **InlineAlert**: one line (title plus optional description plus one action
  link) with a 3px left rule in the tone colour on `panel`.
  Tones `bad`, `warn`, `info`, `neutral`. For page-level conditions only;
  field errors belong to the field.
- **ConfirmDialog**: shadcn `alert-dialog`. Title is the question ("Delete
  Checkout API?"), body says what is lost, the confirm button repeats the
  verb ("Delete check"). Typing the name is required only for deleting an
  organization.
- **KeyValue**: a `dl` of label and value pairs in two columns (label
  `text-label` `fg-subtle`, value `text-body`), for run and incident metadata.
- **CodeBlock**: `sunken` background, 12/20 mono, copy button top right,
  horizontal scroll, optional line numbers for scripts.
- **Timeline**: vertical rail, 16px icon per event in the tone colour, actor
  and verb in `fg`, absolute time in `fg-subtle` with relative time in a
  tooltip, comment bodies as prose. Used by incident detail, the status page
  and draft progress.
- **Tabs**: underline tabs with a 2px `fg` indicator under the
  header; tab state in the URL. Not used for filtering lists.
- **FormSection / Field / ActionBar**: section heading and description on top,
  fields in a single 720px column, two-up only for short related
  pairs (method and URL, starts and ends). Help text 4px under the input in
  `text-meta`. Errors replace help text in `bad-text`. The ActionBar is sticky
  at the bottom with a top line, Cancel left of the primary.

## Voice and microcopy

- Sentence case for everything: titles, buttons, headers, menu items, tabs.
  Proper nouns and acronyms keep their case (HTTP, TCP, AI, Slack).
- Buttons are a verb and an object: "Create check", "Run now", "Send
  invitation", "Delete organization". Never "OK", "Submit", "Continue" alone.
  A busy button keeps its label and adds a spinner; progress text ends with the
  ellipsis character ("Saving…").
- Status words: checks are Passing, Degraded, Failing, Paused; runs are
  Passed, Degraded, Failed; incidents are Open, Acknowledged, Resolved.
- Messages say what happened and what to do, in that order, in one or two
  sentences, without "Oops", exclamation marks, or blame. Error states include
  the server's message and, when present, the request ID in mono.
- Empty states name the next action: "No checks yet. Create one to start
  monitoring a URL." Filtered: "No checks match "api"." with "Clear filters".
- Time: relative in lists and stats ("3m ago" in compact cells, "3 minutes
  ago" in sentences) with the absolute time in a tooltip; absolute in detail
  metadata, timelines and exports ("Oct 17, 2026, 12:46:03 CEST").
- Numbers: a space before units ("238 ms", "1.84 s", "12 MB"); durations in
  ms below 1 s without decimals, then seconds with two decimals, then "2 min
  5 s"; uptime with two decimals below 100 and never rounded up to 100%
  when a failure occurred; counts in full below 10,000 then "12.4k".
- No emoji anywhere.

## Icons

lucide-react only. 16px in buttons, inputs, nav, tables and menus; 14px only
next to 12 to 13px meta text; 20px in empty-state tiles. Default stroke (2 on
the 24 grid, which draws at 1.33px at 16px); never `absoluteStrokeWidth` and
never a per-icon stroke override. Icons take `currentColor`, muted by default,
`fg` when active. Check kinds always use the same five icons (Globe for HTTP,
Network for TCP, MonitorPlay for Browser, Gauge for Performance, Heart for
Heartbeat). Icon-only buttons carry an `aria-label` and a tooltip.

## Accessibility

- Focus: every interactive element shows a 2px `accent` ring with a 2px
  offset in the surface colour (`ring-2 ring-ring ring-offset-2`), measured at
  5.16:1 (light) and 6.40:1 (dark) against the page. No `outline: none`
  without a replacement.
- Contrast: measured as above, rechecked by the contrast script whenever
  `styles.css` changes.
- Every input has a visible label; placeholders are examples, not labels.
- Colour is never the only carrier of status: every dot and bar has text
  beside it or an accessible name.
- Tables use real `th` with `scope`, sortable headers expose `aria-sort`,
  row links are real anchors.
- Hit targets at least 24px; touch targets 32px or more on mobile.
- Live updates (SSE) do not move focus; new rows appear without shifting the
  row under the pointer.

## Consistency checks

Run on every change that touches a route, by screenshot and by script:

1. The title's left edge is at the same x on every app page at 1440 and 390.
2. One `h1` per page, rendered by PageHeader; no other element uses
   `text-title`.
3. Every table is a DataTable: same header height, row height and header
   colour.
4. Status colours come only from `status.tsx`; no raw Tailwind colour classes
   (`bg-red-500`) in `routes` or `components/app`.
5. No `max-w-*`, `p-*` on a page root, or arbitrary text sizes in route
   files; layout comes from the templates.
6. No horizontal overflow at 390px.
7. Every route has a `pendingComponent`, an empty state and an error state.
