# UI audit

State of the web app at 57b5a15, before the design system. Every route was
captured at 1440x900 and 390x844 in light and dark, with the demo
organization (7 checks, 2 open incidents, one status page, one maintenance
window, one failed AI draft). Measurements below come from
`getComputedStyle` and `getBoundingClientRect` on the running app, not from
reading class names.

## Shell

- The top bar (`routes/_app/$org.tsx`) is 56px tall and holds only the
  sidebar toggle and search. It carries no breadcrumb or page title, so on
  every page the first 56px say nothing about where you are.
- The sidebar lists all eight settings pages as top-level items beside
  Overview and Checks: 18 items in three groups. Settings has no navigation
  of its own.
- On full-page captures the sidebar stops at the viewport height and the
  rest of the page shows a bare strip beneath it (check detail, runs, check
  form). The sidebar is not sticky and its background does not continue.
- In dev, the TanStack devtools trigger sits over content in the bottom
  right corner on every page and covers the last table column on runs and
  check detail (dev only, but it hides content during review).

## Page widths

`Page` defaults to `max-w-7xl` (1280px) and eight routes override it with
their own class. Measured content width of the element holding the `h1`:

- 1184px (7xl, padded): overview, checks, check detail, check new/edit,
  incidents, runs, run detail, AI drafts.
- 1024px (5xl): draft detail, status page editor, maintenance, alerts,
  audit log.
- 896px (4xl): incident detail, status pages list, settings general,
  members, locations, secrets, API keys, usage.
- 768px (3xl): account, public status page.
- 384px (sm): onboarding, auth forms.

So the title moves between x=288, 368, 432 and 496 as you navigate
(incident list at 288, its detail at 432; settings general at 432, alerts at
368, audit at 368, account at 496). Narrow pages are centred, wide pages are
left-aligned with the content, so the left edge jumps.

## Page headers

- Every `h1` is 24px/600 except the public status page (30px/600). That part
  is consistent; everything around it is not.
- Description line: present on most list pages, absent on check detail, run
  detail, incident detail, draft detail and the status page editor, where a
  metadata line with dots (`HTTP · every minute · prod`) takes its place
  with different spacing.
- Status placement in titles differs on every detail page: a bare dot
  before the title (check detail), a badge before the title (run detail), a
  badge on the metadata line below (incident detail, draft detail, status
  page editor, which shows "Passing" as the page's own status).
- Actions: primary on the right in most pages, but runs puts a
  Failures/All filter in the action slot, and settings pages put their
  primary action (Save, Send invitation, Create) inside cards instead.
- No breadcrumbs anywhere. Check detail, run detail, incident detail and
  draft detail have no way back other than the sidebar.
- Long titles: incident detail truncates "Nightly backup job is failing:
  N..." at 390px, losing the cause, which is the useful half.

## Spacing and section rhythm

- Gap between header and first block: 24px (`pb-6`) everywhere, but check
  detail adds an unlabeled `Performance` h2 at 18px with its own range
  toggle, so the first block there is a section heading and elsewhere it is
  a card.
- Gap between cards: 16px on overview and check detail, 24px between the
  two drafts columns, 16px elsewhere.
- Card padding is shadcn's default 24px, with the card title 24px below
  the top edge and another 24px gap before content. A card holding one line
  of text ("No secrets yet.", "Shared locations: Local") is 100px tall.
- Section headings come in four styles: `CardTitle` at 16px/600 (most),
  `CardTitle` at 20px/600 (check detail stat values reuse CardTitle), 24px/600
  (overview stat values), and an `h2` at 18px/500 (check detail
  Performance).

## Cards

Cards are used for everything, including things that are not cards:

- Overview: 7 cards, including one wrapping a list of two incident rows.
- Check detail: 9 to 10 cards. Each chart, the definition, the locations
  table and the recent runs table are separately carded.
- Run detail: 3 cards plus a tab strip inside a card.
- Settings: every form is a card, every list is a card, and empty lists are
  cards with a centred sentence.
- Checks, incidents and runs lists use no card at all; their table sits in a
  bordered rounded box instead. So the same thing (a table of records) is
  carded on check detail, settings and drafts, and boxed on list pages.

## Stat tiles

Three different implementations of "label plus number":

- Overview: label 14px muted, value 24px/600, red when non-zero, a third
  line of 12px detail. 113px tall.
- Check detail: label 14px muted, value 20px/600 via `CardTitle`, no third
  line, values never coloured even at 0.0% uptime. 90px tall.
- Incident detail: label 14px muted, value 14px/500 and the value is a link
  ("View run"), so the tile is a navigation item that looks like a metric.
- Runs value on check detail reads "22 · 0 failed", two metrics in one tile.

## Tables

The shadcn `Table` is used directly in 11 places with no wrapper, so each
page decides its own row content and alignment:

- Header cells: 14px/500 in full foreground colour on every table. Headers
  are as loud as data; no table uses muted or smaller headers.
- Row heights: 37px (locations on check detail, audit, projects), 39px
  (drafts), 49px or 63px in the same checks table (rows with a tag are 14px
  taller), 53px (runs, incidents, members) because a second line is
  stacked under the first cell.
- Numeric alignment: duration right-aligned on runs; uptime right-aligned on
  checks; the "Checks" and "Failing" columns on settings projects are
  right-aligned but sit mid-table; p95 on check detail locations is right.
  Not one table uses `tabular-nums`, so a column of durations wobbles.
- Combined cells: checks "Last run" shows `19 seconds ago · 68 ms` in one
  right-aligned cell, mixing a time and a number.
- Whole-row links: checks rows navigate on click; runs rows navigate on
  click; incidents rows navigate via the title only; drafts rows are a link
  on the goal only. Keyboard users get different behaviour on each.
- The status column is a coloured dot with no header on checks, a badge
  with a "Status" header on runs and incidents, and a badge in a middle
  column on drafts.
- Empty tables: API keys, alert routes and deliveries render a header row
  with nothing below it. Secrets and channels render a sentence in a card
  instead. Runs on check detail renders "No runs yet." as a centred
  paragraph.
- Runs, incidents, audit and check detail recent runs page with a
  full-width ghost "Load more" button under the table; nothing tells you
  how many rows are loaded or that more exist until the end. A first page
  of runs is 25 rows and 1636px tall.

## Filters and toolbars

Four different controls do the same job (choose a subset of a list):

- Checks: a search input, then a segmented button group with coloured dots
  and counts (`All 7 | Failing 2 | ...`), then a kind select.
- Incidents: a shadcn `Tabs` list (`Open | Resolved | All`) on a muted pill
  background, placed where checks puts its toolbar.
- Runs: a `ToggleGroup` (`Failures | All`) in the page header's action slot,
  with Failures first.
- Check detail recent runs: a `ToggleGroup` (`All | Failures`) inside the
  card header, with All first. Same filter, opposite order to runs.
- Check detail range: a `ToggleGroup` (`24h | 7d | 30d | 90d`) beside an h2.

## Status colour and status components

- `components/app/status.tsx` maps 22 strings to five tones. "Acknowledged"
  shares amber with "degraded", so an acknowledged incident looks like a
  slow check. "Pending" and AI draft states use `bg-sky-500`, the one raw
  Tailwind colour in the app, outside the token set.
- Status is drawn three ways: a pinging 10px dot (checks list, needs
  attention, check title), an outline badge with an 8px dot (runs,
  incidents, drafts), and a solid coloured tile on charts. The ping
  animation runs on every failing dot at once, so a page with five failures
  has five things pulsing.
- Inline alerts use red text on a white card with a red border (check
  detail "Incident open", run detail "What failed") and a filled red banner
  on the public status page ("Some systems are down"). The draft detail
  error is red text with no surface at all.
- Measured contrast of status tokens on the light background: success
  3.20:1, warning 2.24:1. Warning fails even the 3:1 non-text minimum, so the
  amber dot for "degraded" is not reliably visible on white. Destructive is
  4.70:1, enough for text.

## Charts

- Overview "Runs, last 24 hours" and check detail "Runs" are stacked bars
  with fully saturated red and green blocks; with one hour of history the
  chart is one wide slab that reads as a flag. Bars have no maximum width.
- Response time draws p50 and p95 as two colours (`chart-1` indigo,
  `chart-2` teal) with dot markers only and no visible line when there are
  few points; there is no legend.
- Chart axis labels are 12px muted, gridlines solid. Each chart sits in its
  own card with a 16px title and no unit in the title.
- Usage "Runs, last 30 days" uses a different chart colour (teal stack with
  an indigo cap) from overview's red/green for the same unit.
- Light-mode chart tokens on the card: chart-2 2.87:1, chart-3 2.36:1,
  chart-5 2.93:1, all under 3:1.

## Typography

- 61 uses of `text-sm`, 53 `text-xs`, 46 `text-base`, plus one-offs:
  `text-[11px]` and `text-[10px]` (auth showcase), `text-lg`, `text-xl`,
  `text-3xl`. Body text on tables and forms is 14px; card descriptions are
  14px; secondary lines under table cells are 12px.
- Mono is used for the HTTP definition, assertions, audit actions and
  details, secret names and API key snippets, but not for run IDs, durations
  or the check URL in the header.
- No `tabular-nums` on any table; only overview stat values use it.

## Buttons and controls

Measured heights inside `main`: 28px, 32px and 36px buttons appear on the
same page on check detail, check form, settings and maintenance. Inputs are
36px everywhere, so a 32px "Add" button sits beside a 36px input on
secrets, API keys, locations and the projects form, and the edges do not
line up. Toggle group items are 32px, tab triggers 29px.

- Primary action placement in forms: right-aligned below the card (check
  form "Create check"), right-aligned inside the card (settings "Save"),
  full width (drafts "Write the check", maintenance "Schedule", onboarding
  "Create"), or inline at the end of a row (secrets "Add", invite "Send
  invitation").
- Disabled primary buttons are a washed-out indigo (Create page, Send
  invitation, Schedule, Change password) and dominate their card while
  saying nothing can be done.
- Destructive: General settings uses a filled red "Delete organization"
  inside a red-bordered card; members uses an icon-only trash with no
  confirmation copy visible; maintenance windows use an icon-only trash in
  the card corner.

## Forms

- The check form splits fields across three cards with headings "Kind"
  (a label, not a heading), "HTTP check" and "Schedule and alerting". The
  "Try it" panel sits in a fourth card on the right and stays in place
  while the form scrolls away, so on a long form the test result is out of
  view.
- Field help text sits 8px below the input on some fields and in a 3-column
  grid below all three inputs on others (Retries / Open incident after /
  Resolve after).
- The "Kind" radio cards clip their own labels at 1440px
  ("Performance" overlaps its radio).
- Create check has no sticky action bar; on a 1756px form the submit is
  off screen until the end.
- Status page editor and maintenance place the form beside the list in
  two columns; settings pages stack form above list; drafts places form
  left, list right. Three layouts for "create one of these, see the others".

## Empty, loading and error states

- Empty: shadcn `Empty` (icon, title, description, action) is used on
  overview, checks and incidents, and for 404. Everywhere else an empty
  list is a muted sentence ("No channels yet. Incidents still open, but
  nobody hears about them.", "No secrets yet.", "No runs yet.") or an empty
  table header. Status pages and maintenance have no empty state at all:
  with nothing created you see only the create form.
- Loading: no route defines a `pendingComponent`. Skeletons exist on five
  routes (check detail, incidents, audit, admin, runs table) and each is a
  single grey block (`h-40`) of a different size from the content it
  replaces. Other routes render nothing until data arrives.
- Error: route errors use the shared `RouteError` (good). Inline errors
  differ: red text in a bordered card (run detail), red text with an icon
  and no surface (draft detail), toast (most mutations).
- Copy: "that link is invalid or expired" starts lowercase on verify email,
  while every other message is sentence case.
- The admin route renders the 404 state for non-staff users, which is
  correct, but the public status page's own missing-page state is a bare
  centred paragraph, not the shared component.

## Mobile (390px)

Horizontal overflow measured as `scrollWidth - innerWidth`:

- check detail (heartbeat): 402px. The page is twice the viewport wide.
- status page editor: 142px (component rows do not wrap).
- checks: 106px (the status segmented control does not wrap).
- drafts: 82px.
- check detail (failing): 40px; overview, check detail http and vitals:
  17px each (charts and stat grid).

Other mobile problems:

- Checks list hides some columns but keeps the status filter on one line,
  which is what overflows; the table does not collapse to name, status and
  uptime.
- Incidents table truncates both the check name and cause mid-word.
- Check detail stat tiles go two-up with values like "23 · 0 failed"
  wrapping.
- Overview stat labels wrap ("p95 response, 24 / hours").
- Incident detail meta line wraps into three lines with a hanging dot.

## Dark mode

- Surfaces: background, card and popover differ by 0.033 L at most, so
  cards read as outlines with almost no fill difference; separation relies
  on 1.36:1 borders.
- Primary button text on primary: 3.56:1 in dark, below 4.5:1 for 14px text
  ("New check", "Resolve", "Explain this failure").
- Status colours are fine in dark (success 8.29:1, warning 10.11:1) but
  are brighter than the light ones by different amounts, so the red/green
  balance of the charts shifts between themes.

## Auth pages

- The split screen from bd36f88 is consistent across all six pages. The
  form column vertically centres, so on reset password and invite the
  short form floats at mid-height while the showcase column is top-aligned.
- The showcase uses `text-[10px]` and `text-[11px]` for its mock UI, below
  any size in the app's own scale.
- Verify email's error is a red circled X with lowercase copy and a link;
  other pages use form-level error text.

## Accessibility

- Focus ring is `ring-ring/50` at 3px. The ring token is 4.07:1 against the
  light background, and at 50% alpha the visible ring is roughly 1.9:1,
  under the 3:1 non-text minimum.
- Muted foreground is 5.40:1 on the light background and 4.94:1 on muted
  surfaces, which passes, but it is used for 12px secondary lines under
  table cells, where it is the hardest text on the page to read.
- Icon-only buttons (trash in members, maintenance, status page
  components; row action "..." on checks) need checked labels.
- The checks list row is clickable but the row itself is not focusable; only
  the name link is.

## Summary of what has to be designed once

1. One content width rule and one header (breadcrumb, title, status,
   metadata, actions).
2. One table: muted small headers, fixed row height, tabular numbers,
   right-aligned numerics, one row-link behaviour, built-in empty and
   loading rows.
3. One filter bar: search, one segmented status filter, selects.
4. One status vocabulary with five tones and an accessible amber, and
   separate tones for incident lifecycle (open, acknowledged, resolved).
5. One stat tile.
6. Sections instead of cards for page structure; cards only for things
   that are objects.
7. One empty state, one skeleton per template, one inline alert.
8. Settings with its own navigation and one form layout with a consistent
   action bar.
9. Control heights that line up (inputs and buttons the same height).
10. A mobile rule for every table and every toolbar.
