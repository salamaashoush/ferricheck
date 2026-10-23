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
`:root` and `.dark`, and mapped into Tailwind v4 with `@theme inline`. Names
follow shadcn's roles, so primitives from the registry render in the system
without edits; the system adds what shadcn lacks (`sunken`, `faint`, `link`,
`border-strong`, the status and uptime colours, `chart-grid`).

### Colour roles

Neutrals are an OKLCH ramp at hue 270 with chroma 0.001 to 0.016, so greys sit
beside indigo without reading blue. Roles follow Radix step semantics.

- `background`: the page (Radix 1).
- `card`: tables, strips, panels, inputs (white in light).
- `sunken`: table header band, code blocks, form section footers.
- `muted` and `accent`: hover and selected backgrounds (Radix 3 to 4).
- `border`: dividers and container borders (Radix 6).
- `border-strong`: chart cursor, emphasised separators (Radix 7).
- `input`: input and outline-button borders (Radix 7 to 8).
- `foreground`: primary text (Radix 12).
- `muted-foreground`: secondary text, descriptions, table cells that are not
  the record's name (Radix 11).
- `faint` (`--faint-foreground`): tertiary text such as table headers,
  timestamps, axis labels and hints. Never below 4.5:1 on any surface it sits
  on.
- `primary`: indigo, the brand. Primary button fill, selected nav, the first
  chart series. `link` is its text colour, `ring` its focus colour. Never a
  status colour.
- Status, each with a solid (`bg-ok`: dots, bars, chart marks), a text colour
  (`text-ok-foreground`) and a tinted background (`bg-ok-subtle`):
  - `ok` green: passing, passed, resolved, operational.
  - `warn` amber: degraded, acknowledged.
  - `bad` red: failing, failed, open incident, outage. `destructive` is the
    same red for destructive actions.
  - `info` blue: running, queued, exploring (AI drafts), scheduled
    maintenance.
  - `neutral` grey: paused, pending, unknown.
- `uptime-ok` and `uptime-none`: the quiet healthy bar and the no-data bar.

Incident lifecycle maps to the same five: open is `bad`, acknowledged is
`warn`, resolved is `ok`. That is deliberate: an acknowledged incident is
still a problem, just an owned one. Severity does too: critical and major
are `bad`, minor is `warn`.

Screenshots and their review map the same way. A changed screenshot and
an unreviewed one are `warn`: a person has to decide, but nothing is known
to be broken until they do. A new screenshot is `info`, something to
look at rather than something wrong. Missing (no screenshot could be taken
to compare) and rejected (someone decided the change is a regression) are
`bad`. Passed and approved are `ok`.

### Values

The values live in `styles.css` and nowhere else; `/_design` renders every
swatch. Light neutrals run from `oklch(0.995 0.001 270)` (background) to
`oklch(0.21 0.006 270)` (foreground); dark from `oklch(0.155 0.004 270)` to
`oklch(0.95 0.003 270)`, with cards two lightness points above the page and
popovers two above that. Brand indigo is `oklch(0.51 0.22 274)` in light and
`oklch(0.55 0.2 274)` in dark.

### Measured contrast

WCAG 2 ratios, computed from the OKLCH values (sRGB, clipped, alpha blended
in gamma space) by `bun run contrast`, which fails when any pair drops below
its minimum and prints every ratio with `--table`. Text needs 4.5:1, marks
and focus indicators 3:1.

At the time of writing:

- Light text: foreground 17.47, muted-foreground 7.03, faint 5.10 on the
  page and 4.78 on muted, link 7.66, white on primary 6.05, white on
  destructive 5.41.
- Light status: text on card 5.50 to 6.01, text on its tinted background
  5.09 to 5.50, solids on card 3.02 (warn) to 5.41 (bad).
- Light focus and charts: the 50% ring 3.04, chart series 3.87 to 6.22.
- Dark: foreground 16.89, muted-foreground 9.10, faint 5.81 (5.26 on muted),
  link 8.61, white on primary 5.01, status text 8.83 to 10.67, solids 3.91
  to 9.23, ring 3.41, chart series 6.20 to 8.07.

Known exceptions, accepted on purpose:

- Dividers (`border`, about 1.25:1) and input borders (`input`, about 1.6:1)
  are below 3:1, as in Geist, Primer and Linear. Inputs are never identified
  by their border alone: every input has a visible label, and focus draws a
  ring at 5:1 or more.
- The quiet healthy uptime bar is 2.35:1 in light (3.33:1 in dark). The bar's state
  is also given as text (the uptime percentage beside it, and the tooltip and
  accessible label per day), and the colours that need attention, degraded
  and failing, are 3.02:1 and 4.38:1.

Registry primitives draw focus as a 3px ring at 50% opacity, so `ring` is
dark enough (`oklch(0.33 0.17 274)` in light) that the blended ring still
clears 3:1. The old dark primary (white on `oklch(0.63 0.19 274)`, 3.56:1) is
replaced at 5.01:1, and the old light warning (2.24:1) by a 3.02:1 mark and a
5.50:1 text colour.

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

The scale is a set of `type-*` utilities rather than `text-*` theme sizes.
Class merging (`cn`) reads any unknown `text-*` class as a colour, so
`text-label text-faint` would silently drop the size; `type-*` never
collides. Tailwind's `text-sm` is redefined to the 13px body size so the
registry primitives, which all use it, match. Do not pass a `type-*` class to
a primitive that sets its own `text-*` size; wrap the content instead.

| Utility | Size, weight | Use |
|---|---|---|
| `type-title` | 20/28, 600, -0.01em | Page `h1`. One per page. |
| `type-heading` | 14/20, 600 | Section headings (`h2`). |
| `type-body` | 13/20, 400 | Default UI text, table cells, controls, form labels (500). |
| `type-prose` | 14/22, 400 | Descriptions and help paragraphs over one line. |
| `type-label` | 12/16, 500 | Table headers, stat labels, nav group labels. |
| `type-meta` | 12/16, 400 | Timestamps, hints under fields; axis ticks at 11. |
| `type-stat` | 24/32, 600, -0.02em | Stat values. |

Mono uses `font-mono` with `type-meta` (12/16) inline and 12/20 in code
blocks. Nothing in the app is larger than `type-stat`, which the public
status page title also uses. Arbitrary sizes (`text-[11px]`) are not allowed
outside chart internals.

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

- Controls: `sm` 32, `md` 36 (default), `lg` 40, the registry's own heights,
  so primitives stay untouched. Toolbars and page actions use the default;
  `sm` is for actions inside tables, form section footers and empty states. Inputs,
  selects, buttons and segmented controls on one row are the same height,
  always. Icon buttons are square at the same height.
- Radii: `--radius-sm` 4 (badges, bars), `--radius-md` 6 (controls),
  `--radius-lg` 8 (tables, strips, popovers), `--radius-xl` 12 (dialogs).
  Pills are full.
- Shadows: none on in-page surfaces.
  Popovers, menus and dialogs use `--shadow-overlay`
  (`0 8px 24px -6px oklch(0.2 0.02 270 / 0.16), 0 0 0 1px border`, as Tailwind's `shadow-md`
  and `shadow-lg` so registry popovers get it). Dark mode
  separates layers by lightness and a 1px line, not shadow.

### Motion

- `--duration-fast` 120ms (hover, press, toggle), `--duration-base` 200ms
  (popover, accordion, tab indicator), `--duration-slow` 300ms (sheet,
  dialog). Easing `cubic-bezier(0.2, 0, 0, 1)` in, linear for opacity out.
- Nothing loops except a spinner inside a busy button and skeleton shimmer.
  Status dots do not ping; the top bar's "Live" dot is static.
- `prefers-reduced-motion` removes transforms and keeps opacity.

### Z layers

`--z-base` 0, `--z-sticky` 10 (table headers, sticky action bars), `--z-header`
20 (app top bar), `--z-popover` 40 (menus, selects, tooltips), `--z-overlay`
50 (dialog, sheet, command menu), `--z-toast` 60.

## Layout

### App shell

- Sidebar: 232px on `background` with a right `border`. Collapses
  to a sheet below `md`. Order: organization switcher; Monitor (Overview,
  Checks, Incidents, Runs, Reports, AI drafts); Communicate (Status pages,
  Maintenance); at the bottom Settings (one entry for all settings pages) and
  the account menu. The incidents count shows only when non-zero, in `bad`.
- Top bar: 48px, sticky, breadcrumb on the left (organization is implied,
  the first crumb is the section), search and the live indicator on the right.
- Content container: `Page`, one width for every app page,
  `max-w-[1200px]`, centred in the space right of the sidebar, padding as
  above. `Page` takes no class name, so a route cannot change it. The left edge of the title never moves between pages.
- Narrow content (forms, settings sections, incident timelines) is
  constrained inside the container to `max-w-[720px]`, left-aligned with the
  title, never centred on its own.

### Templates

Every route renders one of these. A route that fits none is a gap in this
document.

**Dashboard** (overview): PageHeader; a status summary InlineAlert (`bad` or
`warn` naming what is wrong, or a quiet `ok` "All 7 checks passing");
StatStrip of four; sections: Recent incidents, Checks worst first (the ten
that most need a look), Runs chart. With no checks, the page is one
EmptyState holding the quick start.

**List** (checks, incidents, runs, admin): PageHeader with at most one
primary action; Toolbar (search left, status segmented filter, selects at the
end); DataTable; cursor pagination. Empty, filtered-empty, loading and error
states are the DataTable's own.

**Create and list** (AI drafts, status pages, maintenance, and most settings
pages): the create form is a FormSection in the 720px column with its submit
in the section footer, and the existing items are a DataTable in a Section
below it. Creating never happens inline at the end of a row of inputs.

**Detail** (check, incident, run, draft): breadcrumb; PageHeader with status
lead and meta row; InlineAlert for the one thing that needs attention (open
incident, muted alerts, failed draft); then sections. Check detail opens with
a Performance section (StatStrip, time range control in its actions), the
charts two-up, 90-day uptime, locations and definition, and recent runs.
Incident, run and draft detail put the story in the main column and the
metadata in a 280 to 300px rail at `lg`. The incident rail opens with
Ownership, the severity and assignee selects, which save as they change and
land on the timeline.

**Report** (SLA reports): PageHeader with the CSV export as its one outline
action; Toolbar with the period (a month, or a custom range as two date
inputs), the target and the time zone, all in the URL; a StatStrip of four
(availability, error budget left, checks meeting the target, downtime);
then "By tag" and "By check" DataTables sharing the figure columns. A
missed target is the only colour: the availability value in `bad` text and
a Missed badge, and a budget past zero reads "120% over" in `bad`.

**Review** (a suite run's or a browser check's screenshots): breadcrumb
(Suites › run › Visual review, or Checks › check › Visual review);
PageHeader with the review state as its lead (a `warn` dot while anything
is unreviewed), the run or check name in the meta row, and at most two
page actions (Approve all, and an outline Merge baselines where a branch
can merge); one InlineAlert that says what is left ("3 screenshots need
review", `warn`), that all is well (`ok`, "All 24 screenshots match their
baselines"), or why nothing can be approved here (`info`, baselines kept
in the repository); a StatStrip of four (Changed, New, Approved,
Rejected). Then a Toolbar (a StatusFilter of Needs review, Changed, New,
Approved, Rejected, All, with counts) over the review itself: the
SnapshotList in a 300px column and the DiffViewer beside it at `lg`,
stacked below. Selection lives in the URL (`?snapshot=`, `?mode=`,
`?filter=`), so a link lands on one screenshot in one view. With nothing
compared yet the page is one EmptyState; with a filter hiding everything,
the filtered empty state.

Run detail answers four questions above the fold, in order: what failed
(the Verdict's sentence), where and since when (its second line and the
locations at the same tick), what changed since the last pass ("Compared
with the last pass"), and the evidence for it, already open. For a browser
run that evidence is the FramePlayer over the StepList with the failing
step expanded; for an HTTP run, the assertion table, then the HopChain and
the request beside the response. Network, console, the embedded trace
viewer and the runner's output follow; the rail holds the same check
elsewhere, recent runs at the location, the certificate, artifacts with
their expiry, and the run's details. Step, attempt and time live in the URL
(`?step=`, `?t=`), so a link lands on the failing moment.

**Form / Editor** (check new and edit, status page editor, maintenance window,
AI draft): PageHeader, then FormSections. Each section is a heading, a
one-line description and fields in a 720px column. Secondary panels (Try it,
preview) sit in a right column at `xl`, sticky under the header. A sticky
ActionBar at the bottom of the viewport holds Cancel and the primary action.
It is always shown on the check form. A form keeps the values it mounted
with, so a parent render or a live update never resets what the user typed.
Editors made of independent parts (the status page editor) give each
FormSection its own action instead of one ActionBar.

A section with more options than most checks need (the browser check's
context) keeps the common ones in the open and puts the rest in
OptionGroups, collapsed by default, each a heading that names what the
group changes and a one-line summary of what is set ("Locale de-DE, dark
mode" or "Browser defaults"). A group never nests another. Every option
inside has a sentence-case label naming its effect ("Pretend to be
offline", not "Offline mode") and help text saying what it does to the
page, so a reader never needs the documentation to choose. Defaults are
the browser's own, so an untouched group changes nothing. A group holding
a field the API rejected opens itself, so the error is on screen.

**Settings** (general, members, alerts, locations, secrets, browser files,
API keys, usage, audit, account): `SettingsLayout`, a 180px settings
navigation on the left (Organization: General, Members, Alerts, Locations,
Secrets, Browser files, API keys, Connected agents, Usage, Audit log; You:
Account) and the page on the right. Browser files is a Create and list
page: a FormSection to add a storage state or HAR archive to a project
(pasted or uploaded JSON), then a DataTable of the files with what each
holds (cookies and origins, or responses, and their hosts) and the checks
that use it. Like secrets, a file's content is never shown again; it can
be replaced, and deleting one a check uses is refused with the API's
reason in a toast. Each page has its own
PageHeader, so the title sits right of the navigation at the same x on every
settings page, then FormSections and DataTables in the 720px column. Alerts
and the audit log use the full content width for their tables. Below `md`
the navigation becomes a select at the top.

**Public status page**: no app chrome; 720px column; brand title and
description; overall status banner; components grouped, each with UptimeBars
(90 days) and uptime percentage; active notices with a `warn` rule; past
notices as a list; footer "Monitored by ferricheck" and last updated time.
Its title uses `type-stat`.

**Auth** (sign in, sign up, password reset, email confirmation, invitation,
and onboarding and an agent's consent screen without the showcase): the split screen, with the form column
top-aligned at 14vh so short forms do not float. Titles use `type-stat`,
errors are InlineAlerts. The showcase is the one expressive surface: its
headline is larger than the app scale allows anywhere else.

## Components

App components live in `web/src/components/app`. Primitives come from the
shadcn registry into `web/src/components/ui` with `bunx --bun shadcn@latest
add <name>` (dry-run first); app components compose them. A page never styles
a primitive with layout or colour classes that a component prop could carry.

- **Page**: the one content container; takes no class name.
- **PageHeader**: `title`, `lead` (status dot or icon), `badge`, `meta`
  (array, rendered with 12px gaps, no separator dots), `description`,
  `actions`. Actions: at most one primary, then outline buttons, then
  an overflow menu. On mobile actions wrap under the title; the title wraps,
  never truncates.
- **Breadcrumb**: section, then object, in the top bar. A section route
  names itself with `staticData: { crumb }`; a detail route returns
  `{ crumb }` from its loader, so the trail renders on the server with the
  object's name. Pages never draw their own.
- **Section**: `title`, `description`, `actions` (right of the heading),
  children. The only way to put a heading above a block.
- **StatStrip / Stat**: label, value, optional `sub` line, optional
  sparkline (`aside`), `tone` only for `bad` or `warn` when the value itself
  is the problem (uptime below target, p95 over budget); a good value is never
  green. Two values never share one stat. One bordered strip whose dividers
  are a 1px gap over the border colour, so 2, 3, 4 or 6 cells all line up;
  two-up on mobile.
- **DataTable**: typed columns over shadcn `Table`.
  - Columns take `align: "end"` for numbers, `hideBelow` for narrow screens,
    and `grow` for the one column that takes the spare width and truncates.
  - The whole row is a link: the primary cell's `<Link>` takes the `rowLink`
    class, which stretches it over the row, so keyboard, middle-click and
    screen readers all see one real anchor. Controls in other cells take
    `aboveRowLink`.
  - `density` is `default` (40px rows) or `compact` (32px, run history and
    logs). A row with a second line of text (name and email) is 44px.
  - Sorting sets `aria-sort`.
  - `loading` renders skeleton rows of the final height. `empty` and `error`
    are slots.
  - Pagination is by cursor: "Load more" with a "Showing 25" count.
  - Headers are `type-label` in `faint`, sentence case. Numbers are
    right-aligned, tabular, with units. Empty cells are blank. There is at
    most one row action column, last, with no header.
- **Toolbar / FilterBar**: search (min 240px, `/` focuses it), then
  StatusFilter, then selects, then a right-aligned slot. Wraps on mobile;
  never overflows. Filters live in the URL search params.
- **StatusFilter**: a SegmentedControl of status subsets with a tone dot and
  a count ("Failing 2"), ordered All, Failing, Degraded, Passing, Paused; for
  incidents Open, Resolved, All, with Open first because it is the default;
  for runs Failures, All.
- **SegmentedControl**: for mutually exclusive views and time ranges (24h,
  7d, 30d, 90d). Same height as buttons. Built on shadcn `toggle-group`.
- **StatusDot**: 8px circle (10px as a title lead), colour from the status
  map, no animation, `aria-hidden` when a label is beside it.
- **StatusBadge**: dot plus label in the status text colour.
  Always carries text. Labels come from one map in `status.tsx`.
- **UptimeBars**: one bar per day (90 on detail and status pages, 30 where
  a list has the history), flexing to the width with a 2px gap, 32px tall, or
  16px `compact`, 2px radius. A day is ok at 99.9% or more, partial (warn)
  from 95%, an outage (bad) below, and no data when nothing ran (never green). Each bar has a tooltip with the date, status, uptime
  percentage and incident count, and the group has an accessible summary
  ("99.71% uptime over 90 days, 2 days with failures").
- **Sparkline**: inline SVG, 1.25px stroke, `faint`,
  no axes. Only for latency or volume trends, never for uptime.
- **Chart**: wrappers around shadcn `chart` (recharts): `LatencyChart`
  (p50 solid, p95 dashed, optional budget line), `RunsChart` (stacked passed,
  degraded, failed bars with a max bar width of 12px), `VitalsChart`. Three
  to four horizontal gridlines, no vertical ones, y-axis units in one unit per
  axis, x labels sparse, tooltip with absolute time and tabular values,
  legend in the Section's actions slot.
- **EmptyState**: icon tile (20px lucide icon in a 40px `muted` square),
  title, one sentence, at most one action. `block` for a page's main region,
  `inline` (one line) for secondary lists inside a section. When nothing
  exists yet it names the action that creates the first one; when filters
  hide everything it quotes the query and offers "Clear filters".
- **Timestamp / Elapsed**: every relative time and live duration. Relative
  text with the absolute time in a tooltip (or `absolute` for metadata), and
  only that text node may differ between the server render and hydration.
  They re-render every 30s (every second for a running duration).
- **Skeleton**: shaped like the content it replaces (table rows at row height,
  stat values at stat height, a chart box at chart height), shown after a
  200ms delay and for at least 300ms. `PageSkeleton` has one per template
  (dashboard, list, detail, form, settings), used as each route's
  `pendingComponent`; DataTable and StatStrip draw their own while a query
  inside a loaded page is pending.
- **InlineAlert**: one line (title plus optional description plus one action
  link) with a 3px left rule in the tone colour on `card`.
  Tones `bad`, `warn`, `ok`, `info`, `neutral`. For page-level conditions and
  form errors that are not about one field;
  field errors belong to the field.
- **Toast**: sonner, at the top centre of the viewport, over the top bar,
  where nothing a person acts on lives: FormSection actions, the sticky
  ActionBar and dialog footers sit at the bottom, PageHeader actions at the
  top right. A toast confirms something done ("Saved", "Key revoked") or
  reports the failure of an action with no form of its own (a row's
  Revoke, a menu's Delete, a toolbar's Run now). A form's save never
  reports its failure in a toast: an error naming a field lands on the
  field, anything else in an InlineAlert at the top of the FormSection or
  dialog whose action failed (`ActionError`, from a `useAction` made with
  `inline`), or above the ActionBar for a form saved from there. It stays
  until the next attempt, so it is still there once the toasts have gone.
- **ConfirmDialog**: shadcn `alert-dialog`. Title is the question ("Delete
  Checkout API?"), body says what is lost, the confirm button repeats the
  verb ("Delete check"). `confirmText` makes the user type a name first; only
  deleting an organization uses it. A wide change that loses nothing
  (approving many screenshots at once) confirms the same way with the
  primary button instead of the destructive one.
- **KeyValue**: a `dl` of label and value pairs in two columns (label
  `type-label` `faint`, value `type-body`), for run and incident metadata.
- **CodeBlock**: `sunken` background, 12/20 mono, copy button top right,
  horizontal scroll, or `wrap` for long single values (keys, tokens).
- **Verdict** (run detail): the InlineAlert's rule and icon over several
  lines: the failure as one sentence in `type-prose` 500, then plain
  `muted-foreground` sentences (what the page showed, the streak, the last
  pass), then the locations at the same tick as dot, name and status. A
  passing run gets one quiet `ok` line.
- **FramePlayer**: the run's film strip at 16:9 on `sunken`, a step ruler
  (each step a segment sized by its duration, `border-strong`, `bad` when it
  failed, frame times as 1px `faint` ticks, a 2px `foreground` playhead)
  that is a keyboard slider, and play, previous and next step controls.
- **VideoPlayer**: a recorded video in a bordered panel, at the video's
  own aspect ratio on `sunken` (16:9 until it loads). Before playing it
  shows a frame a second in (a quarter in, when shorter) as its poster,
  since a recording starts on a blank page; playing starts from the
  beginning. Under it one control row like the FramePlayer's: play or pause (`sm` icon button), a timeline that is a
  keyboard `slider` (a 4px `border` track, the played part in
  `foreground`, a 2px `foreground` playhead; arrows step 1 s, Page Up and
  Page Down 10 s, Home and End), and the time as "1.84 s of 12.80 s" in
  `type-meta` `faint` tabular figures. A meta row above the controls names
  the file, its resolution ("1280 × 720") and size ("2.4 MB"), with an
  outline `sm` Download button. Space toggles playback while the player
  has focus. Under `prefers-reduced-motion` it never starts by itself.
  An expired video is listed, not played.
- **StepList**: one 44px row per step (status mark, frame thumbnail, title
  with action and request counts, a duration bar on the run's scale, the
  duration in tabular figures). The open step lists its actions with line
  numbers; the failed one shows the error's expected and received, the
  script around the failing line (`SourceFrame`), the call log, and the
  frames before and after.
- **NetworkWaterfall**: a compact DataTable whose last column is the
  request on the run's time axis, split into DNS, connect, TLS, first byte
  and download in the chart palette (`PhaseLegend` under it); failed and
  4xx/5xx statuses in `bad`. **HopChain** draws an HTTP check's requests,
  redirects included, the same way, with the last pass as a dashed
  reference line.
- **Differences**: one bordered list of sentences, each with a mark: a
  `bad` alert for what broke, `warn` plus or minus for what appeared or
  went away, a `neutral` check for "the same as before".
- **Redacted**: every `<secret>NAME</secret>` the runner wrote renders as a
  `muted` pill with a lock and the secret's name, so a reader sees that a
  value was removed and which one.
- **Timeline**: vertical rail, 16px icon per event in the tone colour, actor
  and verb in `foreground`, absolute time in `faint` with relative time in a
  tooltip, comment bodies as prose. Used by incident detail, the status page
  and draft progress.
- **SnapshotList**: the screenshots of a review as a list in a bordered
  panel, one 52px row per screenshot: a checkbox (for bulk decisions) and
  the screenshot as a button holding its status dot, its name in
  `foreground`, the test's title in `muted-foreground` truncated, and the
  status word over the diff share, right-aligned in tabular figures
  ("1.24%"). The open row has the `accent` background, a 2px `primary`
  rule at its start and `aria-current`. Arrow keys and `j`/`k` move
  through it; the list scrolls inside its panel up to the viewport's height
  so the viewer stays in view.
- **DiffViewer**: one screenshot against its baseline in a bordered panel.
  Its head names the screenshot and the test, a meta row (browser,
  platform, branch the baseline came from, diff share and pixels, the
  threshold used), and the decision buttons (Approve as primary, Reject as
  outline; `sm` size, the review state's badge once decided). Under it a
  toolbar: a SegmentedControl of the four views (Side by side, Overlay,
  Slider, Diff) and the zoom group (zoom out, the percentage as a button
  that fits, zoom in), all `sm`. The canvas is `sunken` and as tall as
  the screenshot fitted to its width, between 200px and 480px at `lg`
  (360px below), and every view's images share one transform:
  zooming or panning one pane moves the other the same way. Side by side labels its panes Baseline and
  Actual in `type-label` `faint`; Overlay lays the actual over the
  baseline with an opacity Slider (0 to 100%, labelled); Slider clips the
  actual at a draggable 2px `foreground` divider that is a keyboard
  `slider`; Diff shows the image ferridriver marked, differing pixels in
  red over a faded baseline. A new screenshot shows the actual alone with
  the sentence "No baseline yet. Approving makes this the baseline for
  main."; a missing one shows an EmptyState naming why. Drag pans; Ctrl or
  Cmd with the wheel zooms about the pointer; keyboard focus on the canvas
  pans with the arrow keys.
- **Keyboard shortcuts**: single keys act only while focus is outside a
  text field and no dialog is open. A page that has them lists them in a
  popover opened by its Shortcuts button or `?`, each as a `Kbd`. The
  review uses `j`/`k` (next and previous screenshot), `1` to `4` (views),
  `+`, `-` and `0` (zoom in, out, fit), `x` (select), `a` and `r`
  (approve, reject the open screenshot).
- **Tabs**: underline tabs with a 2px `foreground` indicator. `PageTabs`
  for route-level views under the header; the registry's `line` tabs for
  views of one object's data, such as a run's result. Never for filtering a
  list.
- **FormSection / Field / ActionBar**: section heading and description on top,
  fields in a single 720px column, two-up only for short related
  pairs (method and URL, starts and ends). Help text 4px under the input in
  `type-meta`. Errors replace help text in `bad-text`. The ActionBar is sticky
  at the bottom with a top line, Cancel left of the primary.
  - An API error naming a field (`error.field`) lands on that field through
    `placeError`; only errors about no one field go to the form's InlineAlert.
    Neither goes to a toast (see Toast).
  - A form whose edits a navigation would drop mounts `LeaveGuard`, which asks
    "Leave without saving?" first.
  - **OptionGroup**: the progressive disclosure described under the Form
    template. A full-width trigger row (12px padding, `type-label` heading
    over a `muted-foreground` summary truncated to one line, a chevron that
    turns when open) inside a bordered, `rounded-md` box; open, its fields
    sit under a top line with 16px between them. Its content stays mounted
    while collapsed so an API error can find its field.
  - **BrowserPicker**: the browsers a check runs on, as a SegmentedControl
    that allows several (`multiple`): one segment per browser, at the
    height of the device picker beside it, pressed in `accent` with
    `foreground` text, at least one always pressed. Help text under it
    says that each browser runs every test and a failure on any fails the
    run. Options a chosen browser cannot honour say so in their own help
    text rather than disappearing.
  - A stored credential (webhook URL, signing secret, routing key) is
    write-only. Its field starts blank with a `••••` placeholder and help text
    saying it is set; blank keeps it, and removing it is a separate link
    ("Stop signing"), never an emptied field.

## Voice and microcopy

- Sentence case for everything: titles, buttons, headers, menu items, tabs.
  Proper nouns and acronyms keep their case (HTTP, TCP, AI, Slack).
- Buttons are a verb and an object: "Create check", "Run now", "Send
  invitation", "Delete organization". Never "OK", "Submit", "Continue" alone.
  A busy button keeps its label and adds a spinner; progress text ends with the
  ellipsis character ("Saving…").
- Status words: checks are Passing, Degraded, Failing, Paused; runs are
  Passed, Degraded, Failed; incidents are Open, Acknowledged, Resolved;
  screenshots are Passed, Changed, New, Missing; their review is
  Unreviewed, Approved, Rejected. A diff share is a percentage with two
  decimals ("1.24%", "under 0.01%" when above zero but too small to show).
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
`foreground` when active. Check kinds always use the same five icons (Globe for HTTP,
Network for TCP, MonitorPlay for Browser, Gauge for Performance, Heart for
Heartbeat). Icon-only buttons carry an `aria-label` and a tooltip.

## Accessibility

- Focus: every interactive element shows a ring. Registry primitives draw a
  3px ring at 50% of `ring` (3.04:1 light, 3.41:1 dark, checked by the
  contrast script); app components draw a 2px solid `ring`; charts outline
  the plot. Measured by tabbing through every app page. No `outline: none`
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

1. The title's left edge is at the same x on every app page (268px at 1440,
   16px at 390) and on every settings page (488px at 1440).
2. One `h1` per page, rendered by PageHeader; no other element uses
   `type-title`.
3. Every table is a DataTable: same header height, row height and header
   colour.
4. Status colours come only from `status.tsx`; no raw Tailwind colour classes
   (`bg-red-500`) in `routes` or `components/app`.
5. No `max-w-*`, `p-*` on a page root, or arbitrary text sizes in route
   files; layout comes from the templates.
6. No horizontal overflow at 390px.
7. Every route with a loader has a `pendingComponent`; every list has an
   empty state and an error state.
