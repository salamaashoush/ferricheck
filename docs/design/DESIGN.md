# ferricheck design system

The single source of truth for how the web app looks and behaves. Build a
new page from this document alone; when it needs something this document
does not cover, extend the document first and the page second.

- `research.md` holds the evidence: measurements from other products,
  Vercel's dashboard and its Geist design system (section 10), and the
  structure taken from a second design system (section 11).
- `audit.md` records what was wrong before the first version of this system.
- `web/src/styles.css` holds every token value; `bun run contrast` measures
  them; `/_design` renders the primitives.

## Principles

1. **Status first.** The first thing on every monitoring page answers "is
   anything broken, and where". Status sits before the title on detail
   pages, in the first column of lists, and as a one-line summary at the
   top of the overview. Nothing decorative competes with it.
2. **Calm until something breaks.** A healthy page is neutral: grey type,
   thin lines, no colour. Red and amber are reserved for things that need a
   human, so when they appear they are the loudest thing on screen. A
   passing check never uses a filled colour block or an animation.
3. **One place for each thing.** One navigation (the sidebar, which turns
   into the settings menu inside settings), one modal, one confirmation,
   one settings card, one table, one empty state. A variation comes from a
   prop on the shared component, never from local classes.
4. **Short forms in a modal, long forms on a page, settings in cards.**
   Nothing is created by a form sitting under a table. The rule is under
   "Modal, page or inline".
5. **Words over chrome.** A sentence that says what happened ("Response time
   above 2 s in Frankfurt and Singapore") beats an icon, a colour and a
   badge. Copy is specific, sentence case, and names the object.
6. **Scannable at a glance, exact on inspection.** Numbers right-aligned in
   tabular figures, one row height per table, one status vocabulary. Exact
   values (absolute time, raw status code, run ID) are one hover or click
   away.

## Visual language

Geist's: pure greys, near-black and white, 1px lines, a 14px body, and the
primary action in the highest-contrast neutral (white on near-black in
dark mode, near-black on white in light). Blue appears only for links,
focus and selection, and as the first chart series. Surfaces in the page
are flat and separated by lines; only overlays (menus, popovers, dialogs)
cast a shadow. The page and every card share one background; the quieter
second background (`sunken`) is for the sidebar, card footers, table
headers and code.

## Tokens

All tokens are CSS custom properties in `web/src/styles.css`, defined on
`:root` (light) and `.dark`, and mapped into Tailwind v4 with `@theme
inline`. Names follow shadcn's roles so registry primitives render in the
system without edits; the system adds `sunken`, `faint`, `link`,
`border-strong`, `selection`, the status colours, the uptime colours and
`chart-grid`.

### Colour roles

Neutrals are pure greys (chroma 0) placed on Geist's steps: 100 to 300 for
backgrounds, 400 to 600 for borders, 900 and 1000 for text.

| Role | Light | Dark | Use |
|---|---|---|---|
| `background` | `oklch(1 0 0)` white | `oklch(0.145 0 0)` #0a0a0a | The page, cards, dialogs, inputs. |
| `card` | same as background | same as background | Bordered surfaces in the page. |
| `sunken` | `oklch(0.985 0 0)` #fafafa | `oklch(0.1 0 0)` | Sidebar, card and dialog footers, table header band, code blocks. |
| `popover` | white | `oklch(0.18 0 0)` | Menus, selects, tooltips, command menu. |
| `muted`, `secondary` | `oklch(0.96 0 0)` | `oklch(0.215 0 0)` | Hover fills, skeletons, avatar fallbacks. |
| `accent` | `oklch(0.94 0 0)` | `oklch(0.24 0 0)` | Selected fills (active nav item, open menu trigger). |
| `border` | `oklch(0.925 0 0)` | `oklch(0.265 0 0)` | Every divider and container edge. |
| `border-strong` | `oklch(0.85 0 0)` | `oklch(0.36 0 0)` | Chart cursor, emphasised separators. |
| `input` | `oklch(0.88 0 0)` | `oklch(0.32 0 0)` | Input and outline-button borders. |
| `foreground` | `oklch(0.205 0 0)` #171717 | `oklch(0.948 0 0)` #ededed | Primary text and icons. |
| `muted-foreground` | `oklch(0.47 0 0)` | `oklch(0.72 0 0)` | Secondary text: descriptions, table cells that are not the record's name, nav items at rest. |
| `faint` | `oklch(0.52 0 0)` | `oklch(0.64 0 0)` | Tertiary text: timestamps, hints, placeholders, chevrons. Never below 4.5:1. |
| `primary` | foreground | foreground | The primary button fill, checked checkbox and switch, the org initial. |
| `primary-foreground` | white | #0a0a0a | Text on `primary`. |
| `link` | `oklch(0.5 0.2 258)` | `oklch(0.72 0.14 250)` | Link text (Geist blue-900). |
| `ring` | `oklch(0.33 0.18 258)` | `oklch(0.8 0.12 250)` | Focus. Dark in light mode so the registry's 50% ring still clears 3:1. |
| `selection` | blue at 18% | blue at 30% | Text selection. |
| `destructive` | `oklch(0.55 0.21 25)` | `oklch(0.6 0.21 25)` | Destructive button fill (60% in dark). |

Status colours, each a solid (`bg-ok`: dots, bars, chart marks), a text
colour (`text-ok-foreground`) and a tint (`bg-ok-subtle`):

- `ok` green: passing, passed, resolved, operational, approved.
- `warn` amber: degraded, acknowledged, changed or unreviewed screenshots.
- `bad` red: failing, failed, open incident, outage, missing or rejected
  screenshots. `destructive` is the same red for destructive actions.
- `info` blue: running, queued, exploring, scheduled maintenance, a new
  screenshot, a location or runner that never connected.
- `neutral` grey: paused, pending, unknown, offline, revoked.
- `uptime-ok` (a quieter green so a healthy bar stays calm) and
  `uptime-none` (no data).

Incident lifecycle maps to the same five: open is `bad`, acknowledged is
`warn`, resolved is `ok`. That is deliberate: an acknowledged incident is
still a problem, just an owned one. Severity does too: critical and major
are `bad`, minor is `warn`. A false alarm reads "Not an incident"
(`neutral`), and an attached incident shows "Attached to INC-43" beside
its status rather than a status of its own.

Status reports: investigating and identified are `bad`, monitoring is
`warn`, resolved is `ok`; scheduled and in-progress maintenance are
`info`, completed is `ok`; a draft is `warn` and says "Draft, not
published". Component impact: degraded and partial outage are `warn`,
major outage is `bad`, maintenance is `info`, operational is `ok`.

Screenshots and their review map the same way. A changed screenshot and
an unreviewed one are `warn`: a person has to decide, but nothing is known
to be broken until they do. A new screenshot is `info`, something to
look at rather than something wrong. Missing (no screenshot could be taken
to compare) and rejected (someone decided the change is a regression) are
`bad`. Passed and approved are `ok`.

Status colours come only from `components/app/status.tsx`; no raw Tailwind
colour classes (`bg-red-500`) in routes or app components.

### Measured contrast

WCAG 2 ratios computed from the OKLCH values (sRGB, clipped, alpha blended
in gamma space) by `bun run contrast`, which fails when any pair drops below
its minimum and prints every ratio with `--table`. Text needs 4.5:1; marks
and focus indicators 3:1. Measured 2026-11-14:

| Pair | Light | Dark |
|---|---|---|
| foreground on background | 17.91 | 17.00 |
| foreground on sunken | 17.16 | 17.69 |
| muted-foreground on background / muted / accent / sunken | 6.83 / 6.08 / 5.72 / 6.54 | 7.98 / 7.06 / 6.63 / 8.30 |
| faint on background / muted / sunken / popover | 5.51 / 4.90 / 5.28 / 5.51 | 5.88 / 5.21 / 6.12 / 5.59 |
| link on card / sunken | 6.16 / 5.90 | 8.02 / 8.34 |
| primary-foreground on primary | 17.91 | 17.00 |
| white on destructive button | 5.41 | 8.82 |
| status text on card (ok, warn, bad, info, neutral) | 5.90, 5.73, 6.12, 6.16, 6.83 | 9.77, 11.55, 7.40, 8.63, 7.98 |
| status text on its tint (ok, warn, bad, info) | 5.38, 5.30, 5.53, 5.64 | 8.66, 10.38, 6.70, 7.73 |
| status solids on card (ok, warn, bad, info, neutral) | 3.70, 3.81, 5.18, 4.40, 3.95 | 7.31, 10.38, 5.35, 6.36, 4.08 |
| focus ring at 50% on background / sunken | 3.04 / 3.01 | 3.31 / 3.28 |
| chart series 1 to 5 on card | 4.99, 4.00, 5.05, 4.37, 3.73 | 6.87, 8.42, 6.47, 7.39, 8.86 |

The script also holds the pairs where tokens meet in use: status text on
`sunken` (table headers) and `accent` (selected rows), `faint` on
`accent`, links on every surface and status tint, placeholders on a field,
disabled text (3:1, though WCAG exempts it) and chart series on `sunken`.
Status solids are drawn as 6 to 8px dots, so they keep 3.5:1 on card and
sunken rather than 3:1.

Accepted exceptions, as in Geist, Primer and Linear:

- Dividers (`border`, 1.25:1 light, 1.29:1 dark) and input borders
  (`input`, 1.44:1, 1.56:1) are below 3:1. Inputs are never identified by
  their border alone: every input has a visible label, and focus draws the
  ring.
- The quiet healthy uptime bar is 2.35:1 in light (3.47:1 dark). Its state
  is also text: the percentage beside it and the tooltip and accessible
  label per day. The colours that need attention clear 3:1.

### Chart palette

Charts use semantic colours when the series is a status (passed, degraded,
failed) and the categorical palette otherwise. The categorical palette leaves
out amber and orange so no series reads as degraded. In order, with measured
contrast on panel (light, dark):

1. blue, the accent: `oklch(0.55 0.2 258)` 4.99, `oklch(0.68 0.16 252)` 6.87
2. teal: `oklch(0.58 0.11 186)` 4.00, `oklch(0.72 0.12 186)` 8.42
3. violet: `oklch(0.56 0.18 300)` 5.05, `oklch(0.68 0.16 300)` 6.47
4. pink: `oklch(0.6 0.19 345)` 4.37, `oklch(0.72 0.16 345)` 7.39
5. sky: `oklch(0.6 0.13 225)` 3.73, `oklch(0.74 0.11 220)` 8.86

Percentiles of one metric share a hue: p50 solid, p95 dashed (`4 3`). A
threshold or budget is a dashed `bad` reference line. Passed bars use the
quiet uptime green so a healthy chart stays calm.

### Theme

Light and dark both ship. The `html` element carries `.dark` (next-themes,
`attribute="class"`), and each theme sets `color-scheme` so native controls
and scrollbars follow.

- The choice is System (follows `prefers-color-scheme`), Light or Dark.
- It is kept on the account (`preferences.theme`, changed with `PATCH
  /api/v1/me`), so it follows a person to every browser. next-themes keeps
  a copy in local storage so a reload in the same browser does not flash;
  `ThemeSync` applies the account's value once it loads.
- It is changed in two places that write the same preference: the user
  menu's Theme submenu and the Theme card on Account.
- A surface that must stay dark whatever the theme (a video, a live
  browser) carries the `dark` class itself.

### Type

Geist Variable for UI and Geist Mono Variable for code, IDs, URLs, status
codes and request targets. Both are under the SIL Open Font License 1.1
(research.md, section 10) and are self-hosted through
`@fontsource-variable/geist` and `@fontsource-variable/geist-mono`.
Weights 400, 500 and 600 only. `tabular-nums` on every number in a table,
stat, chart tooltip or timer.

The scale is `type-*` utilities, not `text-*` theme sizes: class merging
(`cn`) reads an unknown `text-*` class as a colour, so `text-label
text-faint` would silently drop the size. `text-sm` is pinned to the 14/20
body so registry primitives, which use it, match. Do not pass a `type-*`
class to a primitive that sets its own size; wrap the content.

| Utility | Size/line, weight, tracking | Geist step | Use |
|---|---|---|---|
| `type-title` | 24/32, 600, -0.04em | heading-24 | The page `h1`, once per page, rendered by PageHeader. |
| `type-card-title` | 20/28, 600, -0.02em | heading-20 | Settings card titles, modal titles. |
| `type-heading` | 16/24, 600, -0.02em | heading-16 | Section headings (`h2`) on list and detail pages, FormSection titles, the sidebar's Settings heading. |
| `type-subheading` | 14/20, 600 | heading-14 | Small headings inside a card or panel. |
| `type-body` | 14/20, 400 | copy-14, label-14 | Default text, table cells, controls, labels (500). |
| `type-prose` | 14/22, 400 | copy-14 | Descriptions and help over one line. |
| `type-meta` | 13/18, 400 | copy-13 | Hints under fields, timestamps, secondary lines in rows and menus. |
| `type-label` | 12/16, 500 | label-12 | Table headers, nav group labels, stat labels. |
| `type-stat` | 24/32, 600, -0.04em | heading-24 | Stat values, the public status page title. |

Mono uses `font-mono` with `type-meta` inline and 12/20 in code blocks.
Arbitrary sizes (`text-[11px]`) are not allowed outside chart internals.
Inputs use 14px from `md`; below it registry inputs are 16px so iOS does
not zoom.

### Spacing

4px base. The working set is 4, 8, 12, 16, 24, 32, 40 (Tailwind 1, 2, 3, 4,
6, 8, 10). 2 and 6 only inside components.

- Page padding: 16 on mobile, 32 from `md`. 32 above the page header.
- Page header to first content: 32.
- Between settings cards, and between FormSections: 24.
- Between page sections (list and detail pages): 40; heading to content 12.
- Inside a card: 24 padding; title to description 6; header to controls 20;
  between fields 20.
- Inside a modal: 24 horizontal; 24 above the title; 16 between header and
  body; 20 between fields; 24 under the body.
- Filter bar gaps: 8.

### Sizes, radii, shadows

- Controls: `sm` 32, default 36, `lg` 40 (Geist small, medium, large),
  the registry's own heights. Page actions, toolbars, dialog footers and
  form fields use the default; `sm` is for card footers, card header
  actions, table rows and empty states. Controls side by side share a
  height. Icon buttons are square at the same height.
- Table rows 44 (`compact` 36), header 36. Sidebar items 36. Top bar and
  sidebar header 56, so their bottom lines meet.
- Radii (`--radius` 8px): `rounded-sm` 4 (badges, bars), `rounded-md` 6
  (controls, nav items, tiles), `rounded-lg` 8 (cards, tables, popovers),
  `rounded-xl` 12 (modals). Pills are full.
- Shadows: none on in-page surfaces. Menus and popovers use `shadow-md`,
  dialogs `shadow-lg`, both Geist's materials: a 1px border ring plus soft
  drops, tuned per theme through `--shadow-color` and
  `--shadow-color-strong`. The overlay behind a dialog is black at 50%.

### Motion

- `--duration-fast` 150ms (hover, press, toggle), `--duration-base` 200ms
  (popover, accordion, tab indicator), `--duration-slow` 300ms (sheet,
  dialog). Easing `cubic-bezier(0.2, 0, 0, 1)`; opacity fades linear.
- Nothing loops except a spinner inside a busy button and skeleton pulse.
  Status dots do not animate.
- `prefers-reduced-motion` removes transitions and animations (styles.css).

### Z layers

`--z-sticky` 10 (table headers, ActionBar), `--z-header` 20 (top bar),
`--z-popover` 40, `--z-overlay` 50 (dialog, sheet, command menu),
`--z-toast` 60 (toasts, the skip link).

## Layout

### App shell

One navigation model at both levels, after Vercel's dashboard: the sidebar
lists the sections and stays the same everywhere; the project switcher in
the top bar chooses whether those sections show every project or one.

```
Organization level ("All projects")          Inside a project
+--------------+--------------------------   +--------------+----------------------------
| [A] Acme  <> | [=] [All projects v] / Checks   | [A] Acme  <> | [=] [* Web v] / Checks / Intranet wiki
|--------------|---------------------------   |--------------|----------------------------
| [Find… ⌘K]   |                                | [Find… ⌘K]   |
|  Projects    |  Checks                        |  Overview    |  * Intranet wiki
|  ----------  |  Every project's checks …      |  ----------  |  Failing  HTTP  every minute
|  Checks      |  [All|Failing|…] [Project v]   |  Checks      |  Runs  Locations  Definition …
|  Runs        |  Status  Name   Project  …     |  Runs        |
|  Incidents 4 |                                |  Incidents 2 |
|  Maintenance |                                |  Maintenance |
|  Alerts      |                                |  Alerts      |
|  ----------  |                                |  ----------  |
|  Suites      |                                |  Suites      |
|  Sessions    |                                |  Sessions    |
|  AI drafts   |                                |  AI drafts   |
|  ----------  |                                |  ----------  |
|  Variables   |                                |  Variables   |
|  Tunnels     |                                |  Tunnels     |
|  Locations   |                                |  Locations   |
|  ----------  |                                |  ----------  |
|  Status pages|                                |  Status pages|
|  Reports     |                                |  Reports     |
|              |                                |              |
|  Usage       |                                |  Usage       |
|  Settings    |                                |  Settings    |
|--------------|                                |--------------|
| (SA) Name <> |                                | (SA) Name <> |
+--------------+                                +--------------+
```

Everything below reads one declaration, `web/src/lib/navigation.ts`: the
sidebar's entries and the routed tabs of a section page, each settings
menu, the gate (right) each needs, Find, `switchedPath` and the window
title. It imports nothing, so the end-to-end
specs (`web/e2e/navigation.test.ts`) load it too and cover every entry it
declares.

**Sidebar** (`AppSidebar`, shadcn `sidebar`, 240px, `collapsible="icon"`):

- On `sunken` with a right border.
- Header, 56px with a bottom line level with the top bar's: the
  organization switcher (its mark and name; the person's organizations and
  New organization).
- Find opens the command menu (⌘K on a Mac, Ctrl K elsewhere).
  On a phone, where the sidebar is a closed sheet, a search button in the
  top bar opens it too; Find's state sits above the sidebar, so closing the
  sheet never takes an open Find with it.
- **One list, the same at both levels**: Projects (Overview inside a
  project), then Checks, Runs, Incidents, Maintenance, Alerts; Suites,
  Sessions, AI drafts; Variables, Tunnels, Locations; Status pages,
  Reports. What people work with day to day is here; Settings holds only
  how the organization or project is configured. Groups are quiet
  separators, never labels: nothing in the sidebar is named after the
  project or the organization, which the top bar names. Every entry keeps
  its place and label at both levels; only the first switches. At
  organization level each shows every project the person reaches; inside a
  project, that project's.
- Usage, then Settings, sit at the foot: the organization's usage and
  settings at organization level, the project's inside a project.
  Settings is one entry, current on every settings page. The sidebar never changes shape; settings never replace
  it, and there is no Back row.
- The current entry is the section the deepest loaded route declares in
  `staticData.section`, never a URL prefix: a check's tabs, a run, a
  recording (a session with the recorder on) mark their section, and a page
  that is not found marks none. It alone carries `aria-current="page"`.
- An entry the person may not read is left out (`Gate` in the
  declaration). The Incidents count shows only when non-zero, in
  `bad-foreground`, with its meaning for screen readers: the project's open
  incidents inside one, every reached project's at organization level.
- Items are 32px, `rounded-md`, touching with no gap between them, and
  the separators have 2px above and below; `muted-foreground` at rest,
  `accent` fill with `foreground` and 500 weight when current. Both levels
  fit at 1280x720 without the list scrolling (`navigation.test.ts`
  measures it), with 4px to spare. A new entry must keep that or replace
  one.
- Footer, above a line: the user menu (avatar initials, name, email):
  Account settings (`/account`), Theme, Admin for staff, API reference,
  Sign out.
- Collapsed (⌘B, the top bar's toggle, or the rail) it is 48px of the same
  icons, each with a tooltip; the state lives in the `sidebar_state`
  cookie, read while rendering on the server so it never jumps on load.
  Below `md` it is a sheet opened by the top bar's toggle, which closes as
  soon as a page is chosen in it.

**Top bar** (`TopBar`, 56px, sticky, `background` at 90% with a blur and a
bottom border). From the start edge: the sidebar toggle, the project
switcher, then the page's trail, which takes the remaining width. At the
end, only what is global: the live indicator (from `lg`) and Create. Page
actions never go in the bar; they sit beside the H1.

**Project switcher.** A ghost button reading "All projects" at
organization level, or the project's status dot and name inside one. It
opens a popover, a command list driven from the keyboard:

```
+------------------------------------------+
| [Find project…                     ]     |   focused on open
|  All projects                       [v]  |
| Recent                                   |   the last three opened
|  * Storefront                            |
| Projects                                 |
|  * Mobile API                            |
|  * Payments                              |
|  * Storefront                            |
|------------------------------------------|
|  + Create project                        |   with projects.create
+------------------------------------------+
```

- Every row carries the project's status dot (`projectTone`) and says the
  status to screen readers.
- Archived projects are left out of Recent and the list; a search finds
  them, each marked "Archived" in `faint`.
- Recent comes from `visitedAt`, recorded by `PUT .../visit` whenever a
  project is opened, so it follows the person to every browser.
- **Selecting keeps the section** (`switchedPath`, unit-tested in
  `web/e2e/switch.test.ts`): a list stays the same list in the other
  project, a detail page lands on its section's list, a settings page stays
  the same settings page where the other level has it (General otherwise),
  and All projects goes to the organization level of the same section.
- Create project opens the New project dialog in place.

**Trail** (`Trail` in `top-bar.tsx`). After the switcher: section, object,
sub-page.

- Read from the matched routes: a section route names itself with
  `staticData: { crumb, section }`, a detail route returns `{ crumb }`
  from its loader, so the trail renders on the server with the object's
  real name. It stops at the first route that did not load, so a page that
  is not found shows only the segments that resolved.
- Labels are the sidebar's and the settings menus' word for word
  ("Incidents", "Alerts", "Usage", "Billing"). A section page's tab is not
  a segment: the trail ends at the section, as it ends at the object on a
  detail page. Each
  segment links except the last; Settings opens General, the first
  settings page.
- Ancestors are links in `muted-foreground`, at most 192px and truncated;
  the last is plain text at 500 with `aria-current="page"`. Separators are
  a slash in `border-strong`.
- Below `md` the switcher, compact, and the last segment.
- **The H1 repeats the last segment word for word.** A page whose H1 would
  differ changes its crumb, never the other way round.
- **The window title is the trail reversed, then the project and the
  organization**: "Intranet wiki · Checks · Web · Acme". The `$org` route
  computes it once for every page (`titleOf`); a detail page's tab puts its
  own name first ("History · Intranet wiki · Checks · Web · Acme").

**Create menu.** A primary `sm` button "Create" with a chevron, shown when
the person may make anything. It makes things in the scope the page is in:

- Monitoring: New check, New incident…, New maintenance window (the
  project's form inside a project, the organization-wide one at
  organization level), New alert route… (inside a project the project's;
  at organization level its dialog asks whether it covers every project or
  one), New channel…, New escalation policy and New on-call schedule, each
  policy and schedule a page (the organization's at both levels).
- Testing: New session…, New recording…, New AI draft…, New tunnel….
- Configuration: New variable…, New secret… (one dialog, the second with
  Secret chosen; inside a project the project's, at organization level the
  dialog asks whether every project or one reads it), New environment…,
  Upload file…, New secret store (its page, organization-wide).
- Organization: New project… (the dialog, in place), New status page…, New
  location…, Invite member…, New API key….
- Connect an agent… (with Testing) opens the Connect an agent dialog in
  place: a `lg` Modal with line tabs per client (Claude Code, Cursor, VS
  Code, ferricheck CLI, Other clients), each a copyable CodeBlock. Anyone who sees Create
  sees it; Find offers it to everyone, and both Connected agents lists
  offer it from their empty state.
- At organization level an item that belongs to a project asks which, in a
  submenu of the projects where the person may (`NewInProject` does the
  same for a page's own "New" button). An item that opens a page goes
  there; one that opens a dialog goes to its list with `?create=true`.

**Command menu.** Find lists the checks of the level the page is at: the
project's, or every reached project's with the project's name beside
each. Then the projects, recent first, an archived one only when searched
for. Inside a project with setup steps left, "Set up Storefront" (Get
started) reopens its guide. Last of all, once two letters are typed, a
Documentation group holds the docs' five best matches from their own
index, each with its docs group in `faint`, so the app's own pages come
first and a guide never takes a section's name. Then every section of the level and each of its tabs ("Alerts /
Channels"), the locations, the status pages, the alert channels and the
on-call schedules, and Connect an agent…. Last come the settings the
person may read: a viewer is offered no Members, API keys or Single
sign-on. The objects load only once Find opens; sections, tabs and
settings come from `navigation.ts`, never a second list.

**Project banner** (`ArchivedBanner` in `project-lifecycle.tsx`). A
condition of the whole project, true on every one of its pages, is a strip
under the top bar rather than an InlineAlert on each page: `sunken` with a
bottom border, the top bar's side padding, one line that wraps and its one
action. Only an archived project has one today.

**Skip link.** The first focusable element, "Skip to content", jumps to
`#main`.

### Organization level and project level

Each section at organization level is the same page as inside a project
(`components/app/sections/*`, given `project: null`): a Project column, a
Project facet kept in the URL, and rows that open the object at its
project's URL. The lists come from the organization routes
(`/api/v1/orgs/{org}/checks`, `/runs`, `/suite-runs`, `/sessions`,
`/drafts`, `/tunnels`, `/maintenance`, `/incidents`, `/alert-routes`,
`/environments`, `/browser-files`, `/usage/projects`), which hold only the
projects the person reaches and take `?project=` repeated.

- Organization-owned sections inside a project show what concerns it:
  Locations, the locations it may use; Status pages, the pages that show
  its checks; Reports, its checks; Usage, its share of the organization's.
- **Alerts** is how people get told. Routes (the default tab), Channels,
  Escalation policies, On call and Deliveries, the last four for anyone
  above a guest (`alerts.read`). At organization level Routes lists the
  organization's own (Project "Every project", in muted text) and every
  reached project's; inside a project, its own, then "From Acme"
  read-only. Channels, policies and schedules are the organization's: editable at
  organization level, read-only inside a project, which lists only the
  ones its routes reach, with a sentence linking to them. Deliveries is
  the log at both levels: every reached project's and the alerts about
  none, or the project's own. The tabs sit under a pathless `_tabs`
  layout so a channel's own page (`/$org/alerts/channels/$channelId`)
  has a header of its own under the same section.
- **Routes** lead with what each covers as a phrase ("Critical or major
  incidents tagged payments in every project"), then the project, where it
  sends (a bell for a channel, a siren for a policy) and when, with one
  actions menu. The fallback route is a TableNote under the routes ("Incidents
  no route covers go to …, the fallback", with Change at organization
  level), never a row, since it is never deleted. The route dialog's For
  holds every check, a tag, one check, or infrastructure ("Locations,
  runners and tunnels"; "Its tunnels' alerts" inside a project), then
  Severities and When.
- **An escalation policy** is a full-page form (`/$org/alerts/escalation/new`
  and its own page), since its steps are repeating rows: Details, Steps
  (each a delay after the step before and a picker of whom it pages, as
  chips with a searchable list), Repeat and Acknowledgement. Its page's
  header says how many steps, whether it repeats and how many routes use
  it, with Delete in the overflow. The list's rows open it.
- **An on-call schedule** is a page of its own
  (`/$org/alerts/on-call/$scheduleId`): who is on call now and next, its
  time zone and use in the meta row; Take cover (for someone in its
  rotations) or Add override (for an admin), Edit rotations and an
  overflow with Delete… as actions; then the tabs Shifts and Used by.
  Shifts is two weeks as a timeline, a row per rotation, one for
  overrides and the result last, each person a chart colour as a tinted
  bar with a left rule (readable in both themes), a gap a dashed bad
  block, with Earlier, Today and Later; under it the handoffs as a table,
  which is the accessible reading of the timeline, and the overrides.
  Rotations are edited on a full-page form (`.../rotations`, and
  `/$org/alerts/on-call/new`), one FormSection per rotation: name, shift
  length, first handoff in the schedule's zone, a turn order of members
  with up, down and remove, and optional weekly hours. The list's rows
  open the page; its segments are All, Has gaps and Recently deleted.
- **A policy step's picker** groups Schedules (a red dot when nobody is
  on call), Members and Channels. A step naming a schedule reads
  "whoever is on call in Payments primary" in the policy's sentence.
- **Account** holds how the person is paged: How you are paged (email and
  push, each Off, At once or after a delay, for Urgent and Not urgent),
  Push (the browsers it reaches, Turn on in this browser, Send test page)
  and Your on-call shifts (the next 30 days in every organization, and a
  calendar link shown once).
- **The respond page** (`/respond/$token`) sits in the sign-in frame: the
  incident's title and project, its status, severity and when it opened,
  then whom it acts as and Acknowledge and Resolve as large buttons with
  an optional What fixed it, or for a link posted to a room, Sign in to
  respond. A resolved incident says so instead. An expired link is an
  EmptyState.
- **A channel to an incident tool** shows, under its condition, a Panel
  "Acknowledgements and resolutions from PagerDuty" with Not set up,
  Nothing heard yet or Last heard, a sentence, and the address with Copy;
  its Edit dialog has Signing secret (optional).
- **A check's Alerts tab** (last, after History) lists the routes covering
  it at its severity, or the fallback when none does, and whom each pages
  first.
- **A channel's page** is a detail page: its health as the lead, kind,
  summary and use in the meta row, Send test, Edit and an overflow (Turn
  off, Delete…) as actions; the one condition (Failing since, Switched
  off, Deleted, Nothing sent yet); a StatStrip of the last 7 days
  (Delivered, Failed, Success rate, p95 latency); then the tabs Deliveries
  (that channel's log) and Used by (routes, policy steps and open
  incidents, which are what refuses its delete).
- **Variables** is what checks and suites read. Variables (the default
  tab), Environments and Files. Plain and secret variables are one table,
  a secret's value cell reading "Secret, version 3"; a Kind facet narrows
  it. At organization level the table holds the organization's own (Project
  "Every project", muted) and every reached project's, with Project and
  Environment columns; a guest, who reaches only projects, sees its
  projects' alone. Inside a project it holds everything its checks read:
  its own, its environments' and the organization's in one table, with a
  Scope column ("production", "Every environment", "Acme, every project")
  instead of a "From Acme" section, because which value a check reads is
  a question across scopes: a row a more specific one hides is muted and
  struck through with "Hidden by production". With the Environment facet
  set, the table is exactly what checks in that environment read. The
  organization's rows have no actions inside a project; their sheet links
  to the organization's Variables. Each row opens the variable's
  DetailSheet (`?value=`): its value or version, what reads it (checks,
  private locations, recent suite runs), when a run last received it, and
  its history. Deleting one opens a confirmation built from the server's
  impact: what its checks read instead, or, when they would read nothing,
  a dialog that names them and offers no delete. An environment's row
  links to its values, the Variables tab narrowed to it. A check's Values
  tab (after Definition, shown when its definition reads a name) is what
  its next run reads, marking what changed since its last run; a run's
  Values tab is what that run read. Their names open the variable's sheet,
  and the sheet's Used by opens the checks, so the three link both ways.
  At organization level a fourth tab, Stores, lists the external secret
  stores (Name, Provider, Where, Status, Secrets), each opening a sheet
  with how it is reached (over the internet, or a tunnel linking to its
  page) and what its trust setup must accept, a CopyButton beside each
  value, and Test and Edit in its footer. Adding and editing a store is a
  page (`/$org/variables/stores/new`, `.../$storeId/edit`), not a dialog:
  its sections (Store, Where, Signing in, Network, Reading) run past six
  fields for most providers, and a certificate authority and a tunnel
  are long pickers. Test stays a dialog. A secret read from a store shows
  "From vault-prod, web/stripe#api_key" where a value would be.
- **Usage** is what was used this month: at organization level the
  metered work, runs by day and each project's share; inside a project,
  that project's. The plan and its limits are Billing, in settings.
- Locations live at `/$org/locations/...`, Tunnels at
  `/$org/$project/tunnels/...`; neither is a setting.
- `/$org` is the Projects page, the organization's home: search (`/`
  focuses it), Active, Archived and Recently deleted, a grid or list kept
  in the URL (`?view=list`), failing projects first, each card with its
  status, checks passing out of total, open incidents, its latest suite run
  and the person's role; beside them the health of the projects and the
  open incidents across them.
- The account is the person's, at `/account`, in the frame of the
  organization they had open last. It is a settings page with its own
  menu, "Account settings": Profile (name, theme, email, leaving the
  organization), Security (password, two-factor, sessions) and Connected
  agents (the person's own, in every organization).

### Content widths

`Page` is the only content container and takes no class name or size.
**Every page fills the same box**: from 32px after the sidebar to 32px
before the window's edge (16px below `md`), at every screen size, never
capped and never centred. The H1 sits at the same x on every page and the
content ends at the same x on every page; a detail page's status dot hangs
in the margin before its title. Grids of cards fill the width with
auto-filling columns rather than a fixed count, so a wide window gets more
columns, not wider cards.

Settings pages and full-page forms run to the same end edge: settings
beside their 200px menu, forms under their header, and every card, table
and SettingsCard fills its column. What stays narrow is text and fields,
never a container: descriptions and help stop at 72 characters (PageHeader,
Section, SettingsCard and, by one base rule in `styles.css`, every
FieldDescription), and a form's fields at 42rem inside their full-width
card. `navigation.test.ts` measures every page the declaration names at
1280 and 2560: one `Page` (marked `data-page`), its content 32px from the
sidebar and 32px from the window's edge, nothing overflowing.

## Page templates

Every route renders one of these. A route that fits none is a gap in this
document.

### List page

`Page` → `PageHeader` (title, one-line description, at most one primary
action that creates the thing listed: "New check", "Open incident",
"New session") → `FilterBar` → `DataTable` straight on the page →
`LoadMore` inside the table's frame. No card around the table and no
heading over it: the H1 is the table's title (Primer: never repeat the
page title as a table title).

- **One home per action.** The page's create action is its one primary
  button; the top bar's Create menu reaches the same page or dialog from
  anywhere. Alternative ways to make the same thing (record a journey,
  write with AI) live where the choice is made, on the first step of New
  check, not as extra header buttons.

- Creating opens the page's FormDialog or links to the page's `/new`
  route; never a form above or below the table.
- Empty: the DataTable's `empty` slot holds an EmptyState whose action is
  the same create action, and while the list is empty that is its only
  home: the header, toolbar or card header shows it once rows exist.
  Filtered empty: quote the filter, offer "Clear filters" (outline). Loading
  and error states are the DataTable's own.

### Section page

A sidebar section that holds several kinds of thing (Alerts, Variables,
Suites):
`SectionPage` renders the section's PageHeader (its title and one
sentence, no actions), then DetailTabs over the tabs `navigation.ts`
declares for the level and the person's rights, then the active tab's
panel. It is a detail page's tabs without the object: each tab is a child
route (`/alerts` is Routes, `/alerts/channels` Channels), an unknown tab
or one the level lacks is not found inside the panel, and switching
project keeps the tab where the other level has it.

- The trail and the H1 name the section; the window title names the tab
  first ("Channels · Alerts · Acme").
- Each panel opens with PanelToolbar: its sentence, then its filters (a
  Project or Environment facet) and its create action as the panel's one
  `sm` primary. A list is a DataTable straight in the panel; what is
  inherited follows in a Section of its own ("From Acme"). Variables is the
  exception: there the inherited rows are what a check reads unless
  something hides them, so they sit in the one table with a Scope column.
- With one tab left (a guest without Deliveries, say) there is no bar.

### Dashboard

The overviews: PageHeader (no actions: the top bar's Create makes things);
a status summary InlineAlert (`bad` or `warn` naming what is wrong, or a
quiet `ok`); a StatStrip of four; then sections.

- **A project's** (`/$org/$project`): "All 7 checks passing", or a
  `neutral` "Every check is paused" when every check is; Checks
  passing, Uptime 7 days, Suite pass rate 30 days (the default branch's
  runs), Open incidents; sections Recent incidents, Checks worst first
  (the ten that most need a look), Runs chart, Latest suite runs. Until
  its first run, a project whose setup guide is open for the person is
  the guide (`setup-guide.tsx`, `docs/design/onboarding.md`): the H1
  Overview, "N steps left" in the meta row and a ghost Dismiss, then one
  Panel of numbered steps (Monitor something, Watch it run, Hear when it
  fails, Invite your team, Connect CI or an agent), each a 24px mark (an
  `ok` check when done), its `type-subheading` title, and the current
  step's controls. Monitor something holds line tabs (Paste an address,
  From code, With an agent) and a line of links (New check, Record a
  journey, Write one with AI). Once a run arrives the page is the
  dashboard, with the steps left as a Section "Set up Storefront" after
  the StatStrip. Steps come from `GET .../setup`, each done because the
  thing exists; only a dismissal is stored, per person. With the guide
  dismissed and nothing to monitor, the page is one EmptyState holding
  the quick start, then "Deploy from code" with a deploy file naming the
  project.
- **The organization's** (`/$org`): "2 projects failing: Storefront (2
  checks), Payments (1 check)"; Projects failing, Open incidents, Checks
  failing, Uptime 7 days; sections Projects (worst first, with New
  project) and Open incidents across the projects. Archived projects are
  out of its table and its counts of projects; with every project
  archived the table reads "Every project is archived". With no project, a
  person who may create one gets the create fields inline as the page's one
  action; anyone else reads "You have not been added to a project in Acme
  yet." and the admins who can add them.

### Detail page

The page for one object: a check, a run, a location, a suite run. A
summary at the top answers "is it healthy, and what needs me"; routed tabs
below hold everything else, one kind of thing per tab. The evidence and
options considered are in research.md section 13.

```
Checks / Checkout API                                     (top bar, sticky)
* Checkout API                         [Run now] [Edit] [...]   header
* Failing in 2 of 3 locations  HTTP  POST api.acme.com  every minute
| Incident open                         See what failed ->      condition
Performance                                  [24h|7d|30d|90d]
| Uptime | p50 | p95 | Runs | Flaky |                            summary
| Response time chart   | Runs chart   |
| 90-day uptime                        |
 Runs   Locations (3)   Definition   History                    tab bar (sticky)
 ------
Every result, newest first.                [All|Failures|Flaky] panel toolbar
| the active tab's panel                                      |
```

**When to use tabs.** A detail page uses `DetailTabs` once what sits below
its summary would stack past one screen, or once it holds two or more
kinds of thing (a list of runs and a definition, runners and settings). A
page that is one story read top to bottom (an incident's timeline, a
draft's script and progress) keeps a single column and no tabs. Never divide a page vertically into a long run of headed sections:
each such section is a tab. A tab's panel is short and holds one kind of
thing; a panel that grows its own stack of headed sections is two tabs.

**Above the tabs**, in the layout route, and the same on every tab:

- PageHeader: status lead, title (the object's name), the meta row of key
  facts, and the page actions. Actions on the whole object (pause, delete,
  revoke) sit in its overflow menu there, as a check's do, never in a card
  at the foot of a Settings tab.
- The one condition that needs attention, as an InlineAlert (an open
  incident, muted alerts, unreviewed screenshots, a paused location) or a
  Verdict on a run.
- The summary a person needs first: the StatStrip and the charts that say
  whether the object is healthy, with the control that scopes them (a time
  range) in the summary's own Section actions.

Nothing that grows with use goes above the tabs: lists, histories,
definitions and settings are tabs.

**Naming and order.** Tabs are nouns for what the panel holds, sentence
case, one or two words: Runs, Locations, Definition, Tests, History,
Settings. The first tab is the default and is what most visits are for
(Runs on a check, Steps or Result on a run, Checks on a location, Agents on
a tunnel); the rest follow in how often they are needed, Settings last. A
tab with a count shows it as a pill after the label (Locations 3); counts
are facts already loaded with the header, never a fetch of their own per
tab. A tab that does not apply to this object (Tests on a non-browser
check, Network on a run without a log, Scaling on a shared location) is
left out, never disabled. With one tab left there is no bar: the panel
sits under the summary.

**Routing.** Each tab is a TanStack Router child route of the page's
layout route; the layout holds the header and summary and renders the
panel in its `Outlet`.

- The index route is the default tab, at the object's own URL
  (`/$org/checks/$checkId` is Runs). It is never a redirect.
- Other tabs are path segments (`.../locations`, `.../definition`).
  Where the object also has pages that are not tabs (Edit, Visual review,
  a runner under its location) the tabs sit under a pathless `_detail`
  layout beside them.
- The layout route's loader reads through `ensureQueryData`, which answers
  from the cache, so switching tabs refetches nothing above the bar and
  remounts nothing: only the panel changes.
- Each tab route has its own loader or query and a `pendingComponent`
  (`PanelSkeleton`), so a slow tab shows a skeleton inside the panel while
  the header stays.
- A tab that does not apply throws `notFound()` from its loader, and a `$`
  splat route under the layout throws it for any unknown tab; both render
  the app's not-found state inside the panel, under the object's header.
- Back and forward step through tab changes; reload and deep links open
  the tab in the URL.
- A tab's own filters (Runs: All, Failures, Flaky) are that tab's search
  params, stripped when at their default. `DetailTabs` remembers each
  tab's last search while another tab is open, so leaving Runs filtered to
  Failures and coming back finds it filtered; the memory is in-page only,
  and the URL stays the record of what is shown.
- Search params that scope the summary (a check's `window`, a run's
  `step` and `t`) are passed as `shared`, carried onto every tab's link.
- The breadcrumb and the H1 name the object, never the tab: a tab is a
  view of the object rather than a level below it, and the bar already
  says which view is open. The window title names the tab ("Locations ·
  Checkout API · ferricheck") so history and bookmarks tell tabs apart.

**Semantics.** The bar is `<nav aria-label="Check">` (the kind of object)
holding real links with hrefs, so cmd-click and middle-click open a tab in
a new browser tab. The active link carries `aria-current="page"`, which the
router sets from the URL; nothing tracks the active tab in state. It is
not `role="tablist"`: that pattern is for panels switched in place with
arrow keys, and these links change the URL. Tab order runs through the
links.

**Look.** 44px tall, sticky under the top bar (`top-14`), on `background`
with a 1px `border` line along its bottom that spans the content width
exactly. Labels are `type-body` 500 in `muted-foreground`, `foreground` on
hover and when active, with a `muted` hover fill; the active tab has a 2px
`foreground` underline under its label, sitting on the line. Counts are
`type-label` pills on `muted`. The first label's text lines up with the H1.
On narrow widths the bar scrolls sideways, never wraps, and keeps the
active tab scrolled into view. Table headers in a panel stick under the
bar.

**Scroll.** A tab link does not reset scroll. If the bar has not reached
the top, the page stays where it is; if it is stuck, the page moves so the
bar is just stuck with the new panel starting at its top, never back past
the summary to the top of the page and never mid-panel. The panel is at
least a viewport tall so that position exists for a short panel too. Back
and forward restore each entry's own position.

**Inside a panel.** A panel opens with `PanelToolbar`: one sentence on
what the panel holds at the start, and the panel's own filters or actions
at the end (`sm` controls). It never opens with a heading that repeats the
tab's label. A list is a DataTable straight in the panel, its rule or
count in a `TableNote` under the rows; settings are SettingsCards. Empty
is the DataTable's or an EmptyState inside the panel, pending is the
route's `PanelSkeleton`, and a form that would lose unsaved edits on a
tab switch mounts a `LeaveGuard`.

**A browser session** follows the template with its tabs chosen by its
state. Its index tab is Live while it is open and Replay once it ended,
the same route under one label or the other, since a session is watched
while it runs and reviewed after. Console and Network appear once it has
ended with a replay, Steps on a recording, Connect on an open CDP or MCP
session; a live view-only session therefore has no bar, its live view
straight under the header. The header's actions come from the session's
`can`: Take control, Release control or Take over (never shown to someone
who may only watch), Stop recording on a recording, and in the overflow
Extend by, Save sign-in as browser file, Copy ID, and End session… or
Discard recording…. The one condition alert above the tabs, in this
order: an agent asking for a person (with Give up and Done), ends soon
(Keep alive when it ends for being unused, Extend 15 minutes at its time
limit), waiting for or starting a runner, no runner took it, failed, then
ended with its reason. The rail holds Details and the session's Timeline.
A draft's page embeds its session's live view or replay in a Browser
section with an Open session link rather than a second detail page.

**A suite** (`design/suites.md`) is a detail page whose object CI makes:
the Suites section's Suites tab lists them and its Runs tab every run, each
filtered in a FilterBar under the panel's toolbar. A suite's header leads
with its default branch's latest verdict (No runs, `neutral`, before any),
its source in mono in the meta row; the one condition is the failing streak
(`bad`, with Open run), else flaky tests (`warn`), else muted ones
(`neutral`); a StatStrip of four over 30 days on the default branch; then
Runs (the default), Tests and Settings. A run sits under its suite
(`/suites/$suiteId/runs/$runId`), named by its commit's subject, with
Rerun failed as its primary while it has failures and Rerun every test in
the overflow. A test in a run reads Muted (`neutral`) when it failed while
muted, and a run reads Failing (`bad`) while it runs with a failure. Set up
CI is a page of instructions and live state, like Add a runner.

Incident, run and suite run keep their 300px rail at `lg` beside the main
column; their tab bar and panel sit in the main column. The incident rail
opens with Ownership, the severity and assignee as InlineSelects, which save
as they change and land on the timeline. The incident's main column is the
Timeline straight on the page, ending in the comment composer: a textarea
in an InputGroup whose footer holds a `faint` hint and an outline `sm`
Comment button (Cmd or Ctrl with Enter sends). The breadcrumb and H1 are
the incident's title; the check it belongs to is a link in the meta row.

### Report

SLA reports: PageHeader with the CSV export as its one outline
action; a FilterBar with a Month chip, a Custom range chip (the one
date-range control), a Target chip, a Project chip (the projects whose
checks it covers, every one the person reaches when unset; a project's
overview opens it set to that project from its "SLA report" action) and a
Time zone chip (a searchable single-value FacetFilter, UTC when unset), all
in the URL; a StatStrip of four
(availability, error budget left, checks meeting the target, downtime);
then "By tag" and "By check" DataTables sharing the figure columns. A
missed target is the only colour: the availability value in `bad` text and
a Missed badge, and a budget past zero reads "120% over" in `bad`
(past ten times the budget, a multiple: "216× over").

### Review

A suite run's or a browser check's screenshots: breadcrumb
(Suites › suite › run › Visual review, or Checks › check › Visual review);
PageHeader with the review state as its lead (a `warn` dot while anything
is unreviewed), the run or check name in the meta row, and at most two
page actions (Approve all, and an outline Merge baselines where a branch
can merge); one InlineAlert that says what is left ("3 screenshots need
review", `warn`), that all is well (`ok`, "All 24 screenshots match their
baselines"), or why nothing can be approved here (`info`, baselines kept
in the repository); a StatStrip of four (Changed, New, Approved,
Rejected). Then a FilterBar (a status segment of Needs review, Changed, New,
Approved, Rejected, All, with counts) over the review itself: the
SnapshotList in a 300px column and the DiffViewer beside it at `lg`,
stacked below. Selection lives in the URL (`?snapshot=`, `?mode=`,
`?filter=`), so a link lands on one screenshot in one view. With nothing
compared yet the page is one EmptyState; with a filter hiding everything,
the filtered empty state.

### Run detail

Run detail is a detail page. Above its tabs it answers what failed (the
Verdict's sentence), where and since when (its second line and the
locations at the same tick), with the attempts and any diagnosis. The
default tab is the evidence, already open: Steps for a browser run (the
FramePlayer over the StepList with the failing step expanded), Result for
the rest. Recording, Tests, Network, Console, Changes (what differs from
the last pass, a value read differently first), Values (each name the run
read, where its value came from and which version, never a secret's
value), Trace and Output follow, each only when the run has it. The rail
holds recent runs at the location, the certificate, artifacts with their
expiry, and the run's details, its environment among them. Step and time live in the URL
(`?step=`, `?t=`) and carry across tabs, so a link lands on the failing
moment.

A run's evidence is split by kind of thing (`runParts` in the run route's
`-parts.tsx`), never stacked as headed sections in one panel: the first
part is the default tab, each other part a tab of its own at
`/runs/$runId/$part`, in this order and only when the run has it:

- HTTP: Result (the assertions), Request (the request beside the
  response), Timing (the HopChain on the run's time axis).
- TCP: Result (assertions), Connection, Timing. DNS: Result, Answer. SSL:
  Result, Certificate. Multistep: Result (the requests in order).
- Heartbeat: Result (the ping), Pings (the last 10, 44px rows).
- Performance: Result (the Web Vitals), Insights.
- Accessibility: Result (the audit), Page quality, Screenshot.
- Browser: Steps, Metrics (what `check.metric()` and `check.note()`
  recorded).

Result is the assertions wherever a check asserts, since an assertion is
what fails; a run with none opens on the next part instead. One table
cannot hold a waterfall and two bodies, so tabs, which the template
already routes, are the split.

The header's actions are one row at every width: the primary (Explain this
failure) first, then View check, then the previous and next run at this
location as two icon buttons. Below `sm` those two fold into one outline
icon button opening a menu with both, so the row never wraps.

### Settings page

A page of the level it belongs to, inside the normal shell: the sidebar
stays, with Settings current. `SettingsLayout` (from `settings/route.tsx`)
puts the page's header at the start edge like every H1, then the settings
menu, a 200px column sticky under the top bar headed "Organization
settings" or "Project settings" and listing only what the person may read,
beside the settings column, which runs to the page's end edge. Below `lg` the menu is a row that
scrolls sideways above the column. `/settings` is General; one LeaveGuard
covers the page.

Settings are how the organization or project itself is configured, never
what people work with day to day (that is a sidebar section):

- Organization settings: Organization (General, Members, Billing,
  Observability, Data) and Security (API keys, Connected agents, Single
  sign-on, Audit log). Billing is the plan and the limits it sets; what
  was used is Usage. Data ends with Encryption for admins: when the
  organization's key was made and Rotate key (a ConfirmDialog with
  `destructive={false}`, since nothing is lost), its hint following a
  rotation until the values have moved. Connected agents is the admins'
  view of every member's agents and the agent policy; anyone else opening
  it reads who manages it and a link to their own, on their account.
- Account settings (`/account`, `ACCOUNT_SETTINGS`): Profile, Security,
  Connected agents, under the same `SettingsLayout`.
- Project settings: General, Access, Audit log, CI.

```
Members                                              (type-title)
Owners manage owners and billing; …                  (type-prose)

+-------------------------------------------------------------+
| People                                   [+ Invite member]  |  card header
| Everyone in the organization and the role they hold.        |
|-------------------------------------------------------------|
| Name                  2FA   Role       Joined          …    |  list, bare table
| Salama Ashoush (you)  On    Owner      2 days ago           |
|-------------------------------------------------------------|
| 3 members                                                   |  footer strip
+-------------------------------------------------------------+

+-------------------------------------------------------------+
| Organization name                                           |
| How the organization appears in alerts, emails …            |
| [ Acme                         ]                            |
|-------------------------------------------------------------|
| Use 100 characters at most.                        [ Save ] |
+-------------------------------------------------------------+
```

- `PageHeader` with the title and a sentence saying what the page is for.
- Then SettingsCards, 24px apart, in the order a person needs them: the
  thing the page is named for first, destructive cards last.
- A value typed in (a name, a URL, a retention period) is a card with
  `save`: Save is disabled until the draft differs from the saved value,
  shows a spinner while saving, and the card's controls are disabled
  meanwhile. Enter in any field saves that card alone.
- A boolean that takes effect at once (require two-factor authentication,
  the weekly digest) is a Switch that saves on change and confirms with a
  toast; its card has no Save.
- A list (members, keys, domains) is a card whose `list` is a `bare`
  DataTable, with its create action, an `sm` primary, in `headerActions`
  ("Invite member", "Create key", "Add domain") opening a FormDialog, and a
  count or rule in the footer hint. While the list is empty the action is
  the empty state's, not the header's.
- Read-only cards explain why in the hint ("Only owners and admins can
  change this.") and render their controls disabled (`readOnly`).
- **Inherited from the organization**: a project page listing what the
  organization holds for every project (its routes, its maintenance
  windows) shows the project's own first, then a card or Section titled
  "From Acme" with the organization's, rows without actions, and a sentence
  linking to where they change ("Read-only here. Change them in Acme's
  Alerts."). The two never share one table: an inherited
  row with an edit menu would offer what the API refuses.
- **Managed by deploy**: a check, route or window a deploy file declares
  carries an outline Badge "Managed by deploy" beside its name in every
  list, the key in its tooltip (`DeployBadge`); its editor opens with a
  `warn` InlineAlert naming the key and saying the next deploy replaces
  what is changed here.
- **Limited to chosen ones**: a setting that is every project by default
  or chosen projects (a location's Projects) is two RadioCards, the second
  revealing a bordered checkbox list of the organization's projects with
  what each has at stake beside it ("2 checks here"). Lists show the
  default in muted text ("Every project") and a limited one by name beside
  a `Lock` icon, so the exceptions are what stands out; a project's own
  read-only view says whether it was chosen alone or with others.
- Instructions and snippets (connecting an agent, running a tunnel) are a
  card with CodeBlocks and no footer action.
- A danger card (`tone="danger"`) is last: red border, tinted footer, the
  destructive button in the footer opening a ConfirmDialog.
- Pages never wrap themselves in `Page` or `Narrow`; `SettingsLayout` does.

### Full-page form

For a long form (see "Modal, page or inline"): a check, a status page, a
maintenance window, the identity provider, a CI trust policy.

- A route of its own: `/new` to create, the object's page to edit (for
  example `/$org/maintenance/new` and `/$org/maintenance/$windowId`,
  `/$org/$project/settings/ci/new`).
- `FormPage` (the header at the start edge, the form under it at the
  page's full width) or, inside settings, the settings column with its own
  `PageHeader`.
- The form is a stack of `FormSection` cards (heading, one-line description,
  fields), 24px apart. Two fields share a row only when short and related
  (method and URL, starts and ends).
- `ActionBar` sticks to the bottom of the viewport: "Unsaved changes" with an
  amber dot at the start while dirty, then Cancel (outline) and the primary
  ("Schedule window", "Save policy"). An error about no one field sits above
  it in an InlineAlert.
- `LeaveGuard` asks "Leave without saving?" (Keep editing, Leave) when
  navigating away or closing the tab with unsaved changes; a successful save
  marks the form saved before navigating so it does not ask.
- Saving returns to where the person came from (the list or the parent
  settings page) and confirms in a toast.
- Editors made of independent parts (the status page editor) are
  SettingsCards, each saving on its own, instead of one ActionBar, grouped
  into the tabs of a detail page (Reports, Components, Subscribers, Settings) rather
  than stacked. Such a page is a detail page at the default width; its
  form fields keep the 42rem form measure inside their cards, and deleting
  the object is in the header's overflow menu, not a danger card.

### The check form

New check is two steps; Edit check is the second step alone. Research and
the options considered are in research.md section 12.

1. **Kind.** `/checks/new` without `?kind=` shows `KindPicker`: three
   families of three in three columns at `lg` (APIs and jobs: HTTP,
   Multistep API, Heartbeat; Browser: Browser, Performance,
   Accessibility; Network: TCP, DNS, SSL certificate), so the grid is
   always full. Each tile is a link (`?kind=http`), 76px tall: a 36px
   bordered icon square, the kind's name at 500 and one line saying what
   it checks. Under a line, "Record a journey" and "Write with AI", the
   other ways to start a browser check. A draft or a recording skips the
   step (it is a browser check).
2. **Form.** The H1 is "New check" (or "Edit check"); the meta row names
   the kind with its icon and offers Change kind. Then a grid:
   - a sticky section index at `xl`, 180px, one 32px row per section
     with a 2px `foreground` rule on the current one, which is the last
     section whose heading has passed the top bar;
   - the form, one column of FormSections filling the page (Details, the kind's
     own section, Variables, Evidence and Visual comparisons where they
     apply, Schedule, Alerting). Fields keep the 42rem measure inside the
     cards, and only the parts marked `data-wide` (a browser check's
     script editor) span the card;
   - the ActionBar across the bottom: Unsaved changes, then Cancel, Run
     test (outline) and the primary.
3. **Test results.** Nothing is reserved for them until a test runs. Run
   test (or Cmd+Enter in the script editor) opens a results column beside
   the form at `xl` (400px, 460px at `2xl`; the index gives way to it),
   sticky under the top bar and scrolling on its own; below `xl` it
   stacks under the form and scrolls into view. It names where the run
   used values from, lets locations be toggled and the test run again,
   shows one tab per location, says when the form changed since the run,
   and closes with its X; closed, it keeps the last results. A browser
   test's results are the run page's own parts, sized for the column: the
   FramePlayer, the StepList (which drops its thumbnails and bars to fit),
   then the console and the network as Disclosures.

Fields inside a FormSection use container queries (`@xl:grid-cols-2`,
`@xl:grid-cols-3`), so a row stacks when the results narrow the form,
whatever the viewport. A row's fields either all have a description or
none does, so their inputs and help text line up.

**OptionGroup.** A full-width trigger row (12px padding, `type-label` heading
    over a `muted-foreground` summary truncated to one line, a chevron that
    turns when open) inside a bordered, `rounded-md` box; open, its fields
    sit under a top line with 16px between them. Its content stays mounted
    while collapsed so an API error can find its field.

**BrowserPicker.**: the browsers a check runs on, as a SegmentedControl
    that allows several (`multiple`): one segment per browser, at the
    height of the device picker beside it, pressed in `accent` with
    `foreground` text, at least one always pressed. Help text under it
    says that each browser runs every test and a failure on any fails the
    run. Options a chosen browser cannot honour say so in their own help
    text rather than disappearing.

**Stored credentials.** A stored credential (webhook URL, signing secret, routing key) is
    write-only. Its field starts blank with a `••••` placeholder and help text
    saying it is set; blank keeps it, and removing it is a separate link
    ("Stop signing"), never an emptied field.

### Empty and first-run states

- **A region with nothing yet** shows an EmptyState: a 20px icon in a 40px
  bordered tile, a title that says what is missing ("No API keys yet"),
  one sentence on what it is for, and one action that creates the first
  one: the list's create action, which then shows nowhere else on the
  page.
- **A page with nothing at all** (the overview before the first check) is
  the setup guide for whoever may act on it (Dashboard), and an
  EmptyState saying who can for anyone else.
- **A secondary list inside a card** uses the `inline` EmptyState, one
  quiet line ("No values of its own. Its checks read the project's.").
- **Filters that hide everything** quote the filter ("No checks match
  "api"") and offer "Clear filters", never the create action.
- **A permission gap** says who can do it ("Only owners and admins manage
  single sign-on"), never an empty page.

### Docs page

The public documentation at `/docs` (`docs/design/onboarding.md`): no
organization and no sign-in, the same shell as the app with the docs'
own content.

- `DocsShell`: the 240px sidebar on `sunken`, its 56px header holding the
  logo, "ferricheck" and "Docs" in `muted-foreground`; then Search docs
  (⌘K, Ctrl K or `/`) where the app has Find; then every group of
  `docs/nav.ts` under a `type-label` `faint` label with its pages, the
  current one `accent` and `aria-current`. A page's title is its sidebar
  label, on one 36px row: it fits the sidebar whole, at the current
  page's 500 weight too, or it is shortened, never truncated or wrapped.
  Below `md` it is a sheet. The
  top bar has the trail (Docs, group, page), then a ghost Theme icon
  button (kept in the browser, since a reader has no account) and "Open
  ferricheck" as the `sm` primary.
- `DocsArticle` renders into `Page`, so the content box is the app's. The
  article and, from `xl`, a 200px "On this page" `SectionIndex` at the
  box's end edge, 48px apart. No two of its entries read alike, the API
  reference's operation groups after its prose sections included. PageHeader with the page's title, its summary
  as the description and Copy page (outline) with an overflow holding View
  as Markdown. Previous and Next close the article as two bordered links.
- Prose (paragraphs, lists, headings, quotes) keeps 72ch; code blocks,
  tables and callouts fill the article column. `##` is `type-heading` 40px
  above, `###` `type-subheading` 32px above; inline code is mono
  `type-meta` on `muted`. A table is the DataTable's look without its
  behaviour: a bordered frame, a 36px `sunken` header, rows with a line.
- A callout is an InlineAlert's frame (3px start rule, `info` for a note,
  `warn` for a caution) holding prose; tabs are the registry's `line`
  tabs, switched in place.
- Search is a dialog at 540px, 20vh from the top: the input, then one
  group of results, each a page or a page's section ("Concepts / Roles")
  with its group in `faint` at the end.
- **Reference pages** (a CLI command, an API operation) are two panes from
  `2xl`: the article at 44rem (the prose measure and its lists), then a
  sticky second pane filling the box to its end edge with the usage and
  examples, or the request and an example response, as CodeBlocks; below
  `2xl` the pane follows the article. They have no "On this page" index.
  The trail goes below the reference: Docs / Reference / API / Checks /
  Create a check. An operation's meta row is its method and path in mono.
- **Links between them.** The product links into the docs with
  `DocsLink`, whose `to` is a path `docs/nav.ts` declares, so a page
  removed fails the typecheck: once per surface, at the end of the
  sentence it belongs to ("How values are read"), in `text-link`, never a
  help icon. The docs link into the product with `{% app %}`, which goes
  through `/go/to` to fill in the reader's last organization and project;
  the build refuses a path no route of the app has.
- Generated fields (options, parameters, schema properties, tool
  arguments) are one bordered list, a row each: the name in mono 500, its
  type and facts (`-f`, Required, Default, Env) in `faint` mono, then its
  help in `type-prose` `muted-foreground` at 72ch. What nests (an object's
  properties, a `oneOf`'s shapes, a tool's arguments) opens in place with a
  Disclosure ("Show 12 properties"). Code spans in generated help render
  as inline code.

### Public status page

: no app chrome; 720px column; the page's logo
over its title and description, and Subscribe; a status banner naming what
is wrong ("Card payments is down"); open reports and maintenance as cards
with a left rule in their tone (maintenance says when it runs and what it
takes down); components grouped, each with UptimeBars (90 days, from report
impacts) and uptime percentage; past incidents of 14 days; footer with
Incident history, "Monitored by ferricheck" and the last updated time.
Times are the page's time zone, named ("2:00 AM CET"). The page's accent
replaces `primary` there, and only there; the API refuses one white text
does not read on at 4.5:1. The same routes answer at a verified custom
domain's root. Its title uses `type-stat`.

An agent's consent screen names the client and where the browser goes
back to, lets the person pick an organization, and lists the scopes as
what each lets the agent do with its tools ("Run test suites, including
specs it just wrote"), the ones asked for ticked within what the
person's role and the organization's agent policy allow. An organization
whose policy keeps the client out says so in a `warn` InlineAlert, and
Allow access is disabled there. A device sign-in (the CLI's `--device`)
starts at `/device`, one Code field (prefilled from the link the CLI
prints) and Continue to sign in; its consent screen adds the Machine and
Code rows and a `warn` InlineAlert asking the person to check the code
against their terminal, and ends on "Return to your terminal" rather than
a redirect.

**Auth** (sign in, sign up, password reset, email confirmation, invitation,
and onboarding and an agent's consent screen without the showcase): the split screen, with the form column
top-aligned at 14vh so short forms do not float. `AuthFrame` is the one
frame: a short form's column (`max-w-sm`), or `wide` for a consent
screen's scopes; no route sets the width itself. Titles use `type-stat`,
errors are InlineAlerts. The showcase is the one expressive surface: its
headline is larger than the app scale allows anywhere else.

## Modal, page or inline

Decide by the size of the input and what it changes:

1. **Inline edit** when the change is one control on something already on
   screen and takes effect at once: a Switch on a setting, a role Select in
   a members row, an incident's severity and assignee. No Save; a toast
   confirms; a failure reverts and toasts.
2. **A SettingsCard with Save** when the value is typed and belongs to the
   organization or account: organization name, URL, retention, password.
3. **A modal (`FormDialog`)** when something is created or replaced with a
   few fields (up to about six, no repeating rows), the person stays where
   they were, and the result appears in the list behind it:
   - create an API key (the key is then revealed in the same modal);
   - add a variable (one dialog for plain and secret, a SegmentedControl
     choosing the kind, the environment chosen in it inside a project and
     the reading scope at organization level), a domain, a group role, a
     SCIM token;
   - invite a member, set a member's project access;
   - add an environment, rename one; add a private location, rename a
     runner, create a location key (revealed in the same modal), add a
     warm-floor window;
   - upload a browser file or replace its content, give a variable a new
     value or kind (a new version);
   - add or edit an alert channel or a route;
   - create a project, a tunnel, a status page (which then opens its editor);
   - open an incident, start an AI draft or a recording (which then open
     their own pages).
4. **A page of its own** when the form is long (more than about six
   fields, sections, or repeating rows such as conditions), needs a preview
   or a test run, or is worth linking to:
   - a check (new and edit), a status page's editor, a maintenance window,
     an escalation policy, an on-call schedule's rotations, the identity
     provider, a CI trust policy, a secret store;
   - adding a runner to a location. It is an exception to "a few fields":
     the form is one key name, but the page around it is instructions, a
     key shown once, install commands per platform, and a connection state
     that turns live when a runner joins. An admin sends its link to
     whoever runs the machines, and it must survive a reload while they do.
     Its parts are SettingsCards, as an editor of independent parts is.
     Adding an agent to a tunnel is the same page for the same reasons,
     built from the same parts.
5. **A ConfirmDialog** before anything that destroys data or cannot be
   undone, or changes many things at once.
6. **A sheet** (`DetailSheet`) only for inspecting a record without
   leaving the list, such as an audit entry; never for a form or a
   confirmation.

When in doubt between a modal and a page: a modal holds one group of
fields, and at most one long picker (an API key's scopes) may make it
scroll. A form with sections, repeating rows or a preview is a page.

## Components

App components live in `web/src/components/app` and are what pages
import. Registry primitives live in `web/src/components/ui`, are added with
`bunx shadcn@latest add <name>` in `web/` (dry-run first) and are never
edited or styled by reaching into their class names; pass the component's
own `className` or props. Pages never import `ui/dialog` or
`ui/alert-dialog`; they use `Modal`, `FormDialog` and `ConfirmDialog`.

### Buttons

shadcn `button`. Variants:

- `default` (primary: `primary` fill, the highest-contrast neutral): one per
  surface, the action the surface exists for.
- `outline` (secondary): every other action in a header, toolbar or footer.
- `ghost`: icon buttons in rows, low-emphasis actions inside cards.
- `destructive`: only the final confirmation of a destructive action, in a
  ConfirmDialog footer or a danger card's footer.
- `link`: never; links are `<a>`/`<Link>` in `text-link`.

Order: at most one primary, then outline buttons, then an overflow menu. In
footers Cancel is at the start and the primary at the end. A busy button
keeps its label, adds a spinner and `aria-busy`, and is disabled. A button
that cannot act right now is disabled only when it is obvious why (an empty
required field in a short dialog); otherwise it stays enabled and the
submit says what is missing.

### Inputs, select, combobox

- `Input`, `Textarea`, `InputGroup` (for a prefix such as `/` or `https://`,
  or a trailing button) from the registry, always inside a `Field`.
- **InlineSelect** (`inline-select.tsx`) for a value edited where it is
  read (an incident's severity and assignee): a `sm` select trigger with
  no border or fill at rest, its text level with the KeyValue label above
  it, a `muted` fill on hover and while open, a spinner while it saves.
  It saves on change, confirms in a toast ("Severity set to major"), and a
  failure toasts and leaves the saved value showing.
- `Select` for up to about ten options; a combobox (`command` in a
  `popover`) once filtering helps; RadioCards or a SegmentedControl for two
  to three options whose difference needs saying.
- Mono (`font-mono`) for names that are code: secret and variable names,
  slugs, environments, URLs.
- `autoComplete="off"` and `spellCheck={false}` on names, codes and tokens.
- **Dates and times** are `DateTimeField` (`form.tsx`): an outline button
  with a calendar icon and the day ("Oct 31, 2026") that opens the
  registry `calendar` in a popover, and a 112px time field beside it. The
  value is a wall-clock `YYYY-MM-DDTHH:MM`; the zone it is read in is
  always said in the description ("In Europe/Berlin."), and an end says
  how long after the start it falls. No native `datetime-local` or `date`
  inputs.
- Width follows the expected answer: a single-input settings card uses
  `max-w-sm`; selects for short choices `sm:w-48` to `sm:w-64`.

### Switch, checkbox, radio cards, segmented control

- **Switch**: a boolean that applies at once, or a boolean inside a form.
  Label to its start, description under the label, switch at the end of
  the row (`Field orientation="horizontal"`).
- **Checkbox**: one of several independent options, or a row in a list
  being picked. Groups are a `FieldSet` with a legend.
- **RadioCards** (`radio-cards.tsx`, shadcn's choice-card pattern): two to
  six exclusive options, each a title and an optional sentence and icon, in
  1 to 3 columns; the selected tile has a `primary` border. `hideLegend`
  when the card's title already names the choice.
- **SegmentedControl** (shadcn `toggle-group`): exclusive views and time
  ranges (24h, 7d, 30d, 90d), status filters with counts. Same height as
  buttons.

### Field

shadcn `field`: `FieldLabel` above the control (14px, 500), the control,
then `FieldDescription` (13px `muted-foreground`) or, when invalid,
`FieldError` in `bad-foreground` in its place, with `aria-invalid` on the
control. Optional fields say "Optional." in the description; required ones
carry no asterisk. In TanStack forms, `form.AppField` with `TextField`,
`PasswordField`, `NumberField`, `TextareaField`, `SwitchField` from
`form.tsx` does all of this.

### SettingsCard

`settings.tsx`. Geist's Fieldset.

- Props: `title`, `description`, children (controls, padded), `list`
  (a table or list filling the width under the header), `headerActions`
  (beside the title), `hint` (footer start), `save` (`{ dirty, pending,
  onSave, label?, error? }`), `actions` (footer end, besides or instead of
  Save), `error` and `errorTitle` (a failed save, shown at the top of the
  body), `readOnly`, `tone="danger"`, `id`, plus opt-in `collapsible`,
  `defaultOpen` (defaults to `true`) and `summary` (see "Collapsible
  sections").
- Frame: `rounded-lg` border on `card`; body 24px padding; title
  `type-card-title`; description `type-prose` `muted-foreground`, at most
  72 characters wide; 20px to the controls.
- Footer: a strip at least 56px tall on `sunken` with a top border, helper
  text at the start, actions at the end (`sm` buttons). Shown when there is
  a hint, a save or an action.
- With `save` the card is a `<form>` named by its title: Save is disabled
  until `dirty`, a spinner shows while `pending`, the controls are disabled
  meanwhile, Enter saves this card only, and a dirty card registers with
  the shell's LeaveGuard.
- `useDraft(saved)` gives `draft`, `setDraft`, `update`, `dirty`, `reset`
  and `commit`: an untouched draft follows the saved value when it
  refetches; `commit(serverValue)` after a save, so a value the server
  normalised does not read as unsaved.

### Collapsible sections

Four primitives handle progressive disclosure across the app, chosen by
hierarchy and whether they hold form controls:

- **`FormSection` (`collapsible`, `form.tsx`)**: a top-level card section
  in a full-page form (`type-heading` title, `px-6 py-4` header with
  `hover:bg-muted/50`, `ChevronDown` rotating 180°, `border-t` above the
  fields and footer). Opt-in via `collapsible`, `defaultOpen` (defaults to
  `true`), `open`/`onOpenChange`, `summary` (`CollapsibleSummary`: an array
  of strings rendered as quiet `sunken` chips or a single truncated
  `type-meta` line, shown only while collapsed in place of `description`),
  `invalid` (`boolean | number`, counted with `sectionErrorCount`), and
  `expandSignal`. Destructive sections (`tone="bad"`) never collapse.
- **`SettingsCard` (`collapsible`, `settings.tsx`)**: an independent card
  on a settings or detail page (`type-card-title` title with the same
  header bar, summary slot, chevron and `border-t` divider). Keeps
  `<form>` or `<section>` as its outer element and `<fieldset>` disabled
  state intact; `headerActions` sits outside the trigger (`relative z-10`)
  so header buttons never toggle collapse. Danger cards (`tone="danger"`)
  never collapse.
- **`OptionGroup` (`form.tsx`)**: a nested secondary group *inside* a card
  or dialog (`rounded-md border`, `px-3 py-2.5` header, `type-label`
  heading, `defaultOpen={false}`). Its `summary` stays visible in the
  header even while open so chosen options remain readable at a glance.
  Accepts `invalid` (`boolean | number`) and `expandSignal` with the same
  collapsed error affordance as card sections.
- **`Disclosure` (`disclosure.tsx`)**: a borderless inline toggle
  (`ChevronRight` turning 90°, `type-meta` label) for read-only secondary
  detail (raw errors, test console and network logs, nested docs schemas),
  never for form fields.

Shared rules for every collapsible form container (`FormSection`,
`SettingsCard`, `OptionGroup`):

- **DOM persistence (`forceMount`) and hydration.** `CollapsibleContent`
  always mounts with `forceMount` and hides closed content with
  `data-[state=closed]:hidden`. Hidden inputs stay in the DOM so TanStack
  Form, native form submission, `showServerError` and `LeaveGuard` behave
  identically open or closed. Initial open state never reads
  `localStorage` during render, keeping SSR hydration deterministic.
- **Error auto-expand and collapsed badge.** When `invalid` transitions
  from valid to invalid (or `error` / `save?.error` becomes truthy on
  `SettingsCard`), or when `expandSignal` changes while still invalid
  (such as a repeated submit), the section expands automatically in the
  render phase (notifying controlled parents via `onOpenChange` outside
  render). A person may still collapse an invalid section manually; while
  collapsed with errors the card carries a `border-bad/40` frame and a
  compact `"Needs attention"` (or `"{n} errors"`) pill beside the title.
- **Anchor navigation.** Navigating to `#id` (via `SectionIndex` or initial
  URL hash, checked inside `useEffect` and on `hashchange`) expands the
  matching collapsible card automatically.
- **Accessibility (W3C APG).** The outer `<section>` or `<form>` keeps `id`
  and `aria-labelledby={titleId}`. The heading (`<h2>`) wraps
  `<CollapsibleTrigger type="button">` so the button's accessible name is
  the heading text alone, with no block elements inside `<button>`. The
  full header bar is clickable via an `after:absolute after:inset-0`
  pseudo-element on the trigger; keyboard focus draws an inset ring
  (`focus-visible:after:ring-2 focus-visible:after:ring-ring
  focus-visible:after:ring-inset`, and `ring-inset` on `OptionGroup`) so
  `overflow-clip` never clips focus. While collapsed with a summary, the
  trigger links to it with `aria-describedby`. Chevron rotation uses
  `--duration-base`, `--ease-standard` and `motion-reduce:transition-none`.

### Modal

`dialog.tsx`, on shadcn `dialog` and `alert-dialog`. One frame for every
modal.

- **Sizes:** `sm` 420px (a single field, confirmations), `md` 540px
  (default), `lg` 720px (a picker of scopes, a file to paste). Full width
  less 32px on small screens; at most the viewport less 64px tall.
- **Structure:** header (title `type-card-title`, description
  `type-prose` `muted-foreground`), a body that scrolls on its own, and a
  footer strip on `sunken` with a top border whose actions stay in view:
  Cancel (outline) at the start, the primary at the end. The close button
  sits top right.
- **Behaviour:** focus moves into the dialog (the first field, or Cancel in a
  confirmation), is trapped, and returns to the trigger on close; Escape
  and a click outside close it, except while a submit runs.
- `Modal` is for content that is not a form, with a single Close by default.

### FormDialog

- Props: `open`, `onOpenChange`, `title`, `description`, `size`,
  `submitLabel` (verb and object), `destructive`, either `onSubmit` (returns
  a promise; plain state forms pass `action.mutateAsync`) or `form` (a
  TanStack form whose own `onSubmit` calls the API and throws on failure),
  `fieldOf` (maps an API field to a form field), `errorTitle` ("Key not
  created"), `submitDisabled`, `result`, `footerStart`.
- Submitting clears earlier server errors, runs the form's validation, then
  the submit. While it runs every control is disabled, the primary shows a
  spinner, and the dialog cannot be dismissed.
- A failure stays in the dialog: an error naming a field (`error.field`)
  lands on that field, anything else in an InlineAlert at the top of the
  body titled `errorTitle`, and focus moves to the invalid field or the
  alert. Editing the field retires its server error. A TanStack form does
  this through `placeError`; a dialog on plain state wraps each control
  in `DialogField name="email"`, which gives the control `aria-invalid`
  and shows the message under it. A server error that names a field must
  name it (`ApiError::invalid`), never only in its message. A value
  another record already holds is a 409 naming the field the request sent
  it in: a unique violation finds it through the constraint map beside
  `ApiError`'s `From<sqlx::Error>` (`taken` in `error.rs`), and a handler
  that derived the value (a project's slug from its name, a status page's
  from its title) moves the refusal onto that field with `derived`.
- Success closes the dialog, confirms in a toast from the action, and the
  list behind it refreshes. To show something once (a new key or token),
  return `KEEP_OPEN` and pass `result`; the dialog then shows it with a
  single Done.
- Closing resets the form.
- A dialog the Create menu opens reads its open state from
  `useCreateDialog()`.

### ConfirmDialog

- The title asks the question ("Delete Checkout API?"), the description
  says what is lost and ends with "This cannot be undone." when it cannot,
  and the confirm button repeats the verb and noun ("Delete check").
- Cancel at the start has focus by default; the destructive button is at
  the end.
- `onConfirm` may return a promise (pass `action.mutateAsync`, with
  `inline: true` on the action): the dialog stays open with a spinner, and a
  failure shows inside it ("Could not delete project") rather than in a
  toast.
- `body` holds an option the confirmation offers, such as "Also remove
  the 3 runners that joined with it" when revoking a key, checked when it
  is the safe default.
- `confirmText` asks the person to type a name first ("To confirm, type
  acme"), with the input focused: deleting an organization (its slug) and
  deleting a project (its slug), each of which takes a whole team's
  history in one click. A project's delete also lists what goes in
  `body`, from the API's impact, above the field.
- A wide change that loses nothing (approving many screenshots) uses
  `destructive={false}`.
- It wraps a trigger, or is controlled (`open`, `onOpenChange`) when
  opened from a menu. `LeaveGuard` is a ConfirmDialog.

### Page header, section, panels

- **PageHeader**: `title` (`type-title`), `lead` (status dot or icon before
  the title), `badge`, `meta` (array, 12px gaps, no separator dots),
  `description` (`type-prose`), `actions`. 32px under it. On mobile actions
  wrap under the title, and wrap among themselves within the page width, so
  a header never widens the page; the title wraps, never truncates.
- **Section**: `title` (`type-heading`), `description`, `actions` beside
  the heading, children; 40px between sections. The only way to put a
  heading above a block on list and detail pages.
- **StatStrip / Stat**: label, value (`type-stat`), optional `sub` line and
  sparkline; `tone` only for `bad` or `warn` when the value itself is the
  problem. One bordered strip divided by 1px lines; two-up on mobile, the
  whole strip in one row at `lg` up to five. Cells wrap and grow, so a
  last row the count does not fill (five two-up) is shared by its cells,
  never left with an empty one.
- **Panel**: a bordered `card` surface for a block that is not a table.
- **KeyValue**, **CodeBlock**: see below.

### Table

`DataTable` (`data-table.tsx`), the only table. Measurements and the
reasoning for them are in research.md section 12.

- **Placement.** On a list page the table sits straight on the page under
  its FilterBar, in its own `rounded-lg` border. In a settings page with
  several sections it is a SettingsCard's `list` with `bare`, and the
  card's title names the set ("People", "Webhooks"), never the page's own
  title again.
- **Rows.** One line per cell, always. `default` 44px for lists people scan
  and act on; `compact` 36px for logs and histories read in bulk (audit,
  runs, assertions, network). Cells 12px apart (`px-3`), 16px at the
  table's edges. Secondary facts go in their own quieter column, a
  tooltip or the detail sheet, never a second line.
- **Header.** 36px on `sunken`, `type-label` in `muted-foreground`,
  sentence case, a 1px line under it. It sticks under the top bar
  (`top-14`) while rows scroll past, which is why the frame uses
  `overflow-clip` rather than `overflow-hidden`. The header row paints
  `sunken` as well as each cell: automatic layout puts column boundaries
  on fractional pixels, and WebKit drew the pixel two cells shared as a
  thin vertical seam.
- **Columns.** Status first where the record has one (a StatusBadge),
  then the name (500 weight, the row's link), then facts. One column
  `grow`s and truncates; the rest have widths that fit their content.
  Numbers and times align to the end in tabular figures, with units.
  Empty cells are blank. At most one actions column, last, 40px, with an
  `sr-only` header. Columns that matter less hide below a breakpoint
  (`hideBelow`), so the table fits the content width at 1280px; it never
  widens the page (`contain-inline-size`).
- **Text.** Long values truncate with `Truncate`, which shows the full
  value in a tooltip only when it was cut. Monospace only for values that
  are code: URLs and request targets, ids, header and variable names,
  status codes, action codes in a detail. Names, people, labels and times
  are never mono.
- **Rows that open something.** A row that has a page is one real link
  stretched over the row (`rowLink`); a row whose record is read in place
  opens a DetailSheet from a button with the same class, and the open row
  is `accent` (`activeKey`). Controls in other cells take `aboveRowLink`.
- **States.** `loading` draws skeleton rows of the final height;
  `error` shows an EmptyState with Try again inside the frame; `empty`
  is an EmptyState inside the frame: the create action when the list has
  nothing, "No checks match these filters" with Clear filters when
  filters hid everything.
- **More rows.** Cursor pagination: `LoadMore` in a 44px strip inside the
  frame, "Showing 50" and an outline Load more. No page numbers; the API
  pages by cursor and the newest rows are what people read.
- **Selection.** `selection` adds a 40px checkbox column with select-all in
  the header. Selected rows are `muted`. Actions on them float in a
  `SelectionBar` at the bottom of the viewport (popover material, the
  count, the actions as `sm` outline buttons, a clear button), so
  selecting never moves the rows.
- **Narrow screens.** Below `md` the frame scrolls sideways and nothing
  sticks; the `grow` column keeps 160px so names stay readable instead of
  shrinking to a few letters.

### Detail sheet

`DetailSheet` (`detail-sheet.tsx`) on shadcn `sheet`: 520px from the end
edge, full width on phones. A header with the record's title
(`type-heading`), its exact time or subject in `type-meta`, and Previous
and Next (`k` and `j`) when it was opened from a table; a body that
scrolls on its own; an optional footer strip on `sunken` with one action.
Fields are `SheetFields`: label (128px, `muted-foreground`) beside value,
a line between. A payload is a CodeBlock, pretty-printed. The open record
is in the URL (`?entry=`), so a link lands on it.

### Filter bar

`FilterBar` (`filter-bar.tsx`), the row over every list:

```
[All 35|Failing 6|Degraded|Passing 24|Paused 3] [Search checks   ] (+ Kind) (Project | Storefront) (+ Tag)  Clear filters      [Export]
```

- In order: a status segment where status is the question the list
  answers (a SegmentedControl with a tone dot and a count per status,
  always one selected); search (240px, shrinking to 160px before anything
  else does; `/` focuses it); one `FacetFilter` per other dimension; a
  `DateRangeFilter` where time matters; "Clear filters" (ghost) once any
  is set; then, at the end, what acts on the whole list (Export).
- **FacetFilter**: a 36px outline button. Unset it is dashed with a
  PlusCircle and the dimension's name ("Kind") in `muted-foreground`. Set,
  it is solid: the name, a 16px line, and the values (two by name, then
  "3 selected"). Its popover is a Command list, searchable past seven
  options: a checkbox (or a radio dot when the API takes one value), the
  option, its count in `faint` tabular figures, and Clear filter.
- **DateRangeFilter**: the same chip with a calendar icon, showing a
  preset's name ("Last 7 days") or the days ("Oct 12 – Oct 29"). Its
  popover has presets (Today, Last 7, 30 and 90 days, Any time) beside
  a two-month range calendar. Days are inclusive and in the viewer's
  zone.
- Every value lives in the URL (arrays for facets), so a filtered view
  can be linked and Back undoes a filter.
- **Project** is the facet of the organization's aggregates (the incidents
  inbox, reports, the audit log) and of nothing else: a project's own pages
  are scoped by the path. It offers the projects the person reaches, shows
  only past one, and the API filters by it, so a page loaded later holds
  the same projects.
- One line from `md`: chips are as wide as their label, search gives way
  first, and if a list still has too many chips they scroll sideways
  rather than wrap. No native date inputs, no selects in a filter bar.

### Tabs

- **DetailTabs** (`detail-tabs.tsx`) is the only bar of tabs that change
  the URL: the routed tabs of a detail page, specified under "Detail
  page". It takes `label`, `tabs` (`label`, `to`, `params`, `count`,
  `hidden`), `shared` (search params that belong to the summary) and the
  layout's `Outlet` as children. `PanelToolbar` opens each panel and
  `PanelSkeleton` is each tab route's pending state.
- The registry's `line` tabs are for views switched in place inside one
  panel, with no URL of their own: the install commands per platform, a
  run's attempts, a check form's results per location.
- Never for filtering a list; that is a SegmentedControl.

### Badges and status

- **StatusDot**: 8px circle (10px as a title lead), colour from the status
  map, no animation, `aria-hidden` when a label is beside it.
- **StatusBadge**: dot plus label in the status text colour, always with
  text. Labels come from one map in `status.tsx`. `tone` overrides the
  status's own tone where one word is calm in one place and a problem in
  another (below).
- **Locations and runners** share one vocabulary, computed on the server
  so the list, the location and runner pages, the check form's picker and
  the alerts agree:
  - Online (`ok`): called in within the last 2 minutes; a location is
    online while any of its runners is.
  - Offline (locations): called in before, not within 2 minutes. It
    reads `bad` when checks run there or its offline alert is on (the
    API's `attention`), `neutral` otherwise, so an unused lab never paints
    the page red.
  - Never connected (`info`): no runner ever called in. A location turns
    `bad` once checks run there and the offline alert's delay has passed,
    which is when its admins are told.
  - Paused (`neutral`): takes no work; it wins over the others.
  - Runners only: Draining (`info`), online and asked to stop;
    Disconnected (`neutral`), it said goodbye when it stopped; Lost
    (`warn`), silent for 2 minutes without saying goodbye, which replaces
    Offline for a runner; Removed (`neutral`), listed for 30 days.
  - Outdated is a plain `Badge` beside any of them, never a status.
    Unsupported is the same outline `Badge` in `bad` text with a `bad`
    border: older than the minimum the operator set, so refused work.
  The rule "Online means it called in within the last 2 minutes" is
  written in the footer of every runner list.
- **Tunnels and their agents** use the same words, also computed on the
  server (`api/tunnels.rs`):
  - Online (`ok`): an agent holds a socket now. Degraded (`warn`): an
    agent connected for 30 seconds holds fewer sockets than it asked for,
    or over a fifth of the last 15 minutes' connections failed.
  - Offline: had an agent, none now; `bad` when checks go through it (the
    API's `attention`), `neutral` otherwise. Never connected (`info`),
    `bad` once its offline alert went out. Closed (`neutral`): a run's
    tunnel whose run ended.
  - Agents: Online, Disconnected (said goodbye), Lost (`warn`, its sockets
    went away without one), Removed (disconnected by an admin or with its
    key); Outdated and Unsupported badges as for runners, and a "Started as
    `name`" badge when a rename left the agent's `--name` behind.
  - Traffic outcomes are their own words, never run words relabelled:
    Connected (`ok`), Refused (`bad`, outside the allowlist), Unreachable
    (`bad`), No agent (`warn`), Timed out (`bad`).
  - A run through a tunnel with no agent (`errorCause: tunnel_offline`) is
    Not judged, like a platform error, and its verdict names the tunnel.
  - So is a run never sent because a name it reads has no value
    (`errorCause: configuration`); its verdict names the variable, and its
    Values tab marks it "Not defined".
  The rule "Online means an agent holds a socket now; Traffic shows whether
  hosts answer" is written in the footer of the agents list.
- **Browser sessions** are computed on the server too
  (`api/sessions/mod.rs`): Waiting for a runner (`queued`, `info`),
  Starting (`info`), Live (`info`), Ended (`neutral`, with its reason
  beside it in `faint`: ended by a person, idle, time limit), Cancelled
  (`neutral`), No runner (`warn`, no runner took it within 30 seconds) and
  Failed (`bad`, including a runner lost mid-session). The list's status
  segment groups them as Live, Ended and Failed. Who is in control is an
  outline `Badge` in the meta row ("You are in control", "Salama is in
  control"), never a status.
- Plain `Badge` (`outline`, `secondary`) for facts that are not status:
  a provider, "Off", a plan.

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
  legend in the Section's actions slot. Y ticks are explicit: three or four
  intervals from zero on a 1, 2, 2.5 or 5 step, so every label is distinct
  and round ("0 ms, 1 ms, 2 ms, 3 ms"; "0, 2,000, 4,000"), never left to
  the chart library's fractional steps.

### Feedback

- **InlineAlert**: one line (title, optional sentence, one action) with a 3px
  start rule in the tone colour on `card`. Tones `bad`, `warn`, `ok`,
  `info`, `neutral`. For page conditions and form errors about no one field.
  `bad` has `role="alert"`, the others `role="status"`.
- **Toast** (sonner, bottom right, clear of the top bar's project switcher
  and Create menu): confirms one completed thing, named, object first
  ("Key revoked", "Checkout API saved"), or reports the failure of an action
  with no surface of its own (a menu's Run now). An action that lands on the
  thing it made (a new check, project or schedule) confirms by landing
  there, with no toast. Never the only copy of a form's error. One toast per
  action.
- **Skeleton**: shaped like the content it replaces, shown after 200ms and
  for at least 300ms. `PageSkeleton` has one per template (dashboard, list,
  detail, form, settings, review), used as each route's
  `pendingComponent`; a detail page's tab routes use `PanelSkeleton`,
  which fills only the panel.
- **EmptyState**: described under "Empty and first-run states". Props
  `icon`, `title`, `description`, `action`, `variant` (`block` or
  `inline`).

- **Timestamp / Elapsed**: every relative time and live duration. Relative
  text with the absolute time in a tooltip (or `absolute` for metadata), and
  only that text node may differ between the server render and hydration.
  They re-render every 30s (every second for a running duration).
- **Disclosure** (`disclosure.tsx`, on shadcn `collapsible`): detail a
  reader asks for, behind one quiet line: a 14px chevron that turns, then
  the label in `type-meta` `muted-foreground` (`foreground` on hover), the
  content 8px under it. A raw error under its sentence, a test's console
  and network, headers. It replaces native `details`, whose marker and
  focus ring follow nothing here.
- **KeyValue**: a `dl` of label and value pairs in two columns (label
  `type-label` `faint`, value `type-body`), for run and incident metadata.
- **CodeBlock**: `sunken` background, 12/20 mono, copy button top right,
  horizontal scroll, or `wrap` for long single values (keys, tokens).
  `CopyButton` is that copy button alone, for one value shown inline (a
  location's ID in a header's meta row, a read-only field).

### Specialist components

These belong to the pages left for the second redesign pass and keep their
current specifications.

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
- **StepList**: one row per step (status mark, frame thumbnail, title
  with action and request counts, a duration bar on the run's scale, the
  duration in tabular figures). It is sized by its container: under 448px
  wide (a check form's results column) the thumbnail goes, under 512px the
  duration bar, and the counts truncate rather than wrap. The open step lists its actions with line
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
  and draft progress. An event that carries an error (a draft's failed
  attempt) says it as a sentence in `type-prose`, cleaned as the page's
  alert cleans it, with the raw text in a CodeBlock behind a Raw error
  Disclosure.
- **Recorder rail** (a live recording, under the live view on its Live
  tab): the Recorder section is a panel of
  44px rows, a `type-label` name at the start (Mode, Element, Page) and
  `sm` controls filling the rest; the Steps section lists the recorded
  code one 44px row per step, numbered, truncated to one line with the
  full code in a tooltip, the newest kept in view.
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

## Forms

- **Layout.** One column. Label above the control, description under it.
  Two fields share a row only when short and related. Sections in a long
  form are FormSection cards; a short form in a dialog has no sections.
- **Defaults.** Pre-fill the safest choice (90-day key expiry, scopes over
  role, member over admin). Start URL fields with `https://`.
- **Validation timing.** Nothing is red before the first submit. Submitting
  validates every field; after that a field re-validates as it changes. The
  server is the authority: its error for a field lands on the field, and
  editing the field retires it.
- **Server errors.** Shown inline, in the surface whose action failed: the
  field, else an InlineAlert at the top of the dialog body, at the top of
  the settings card, or above the ActionBar. They stay until the next
  attempt. Never only in a toast.
- **Server messages are shown in sentence case.** The API writes messages
  in lower case for logs ("webhook URLs must use https"); `errorMessage`
  capitalises the first letter and ends the sentence with a full stop
  ("Webhook URLs must use https."), wherever it is shown: under a field, in
  an alert after its own title ("Channel not saved"), or in a toast.
- **Submit states.** Enabled until submission starts (a short dialog may
  disable it while a required field is empty); then disabled with a
  spinner and the same label. A settings card's Save is disabled until
  something changed.
- **Unsaved changes.** Full-page forms show "Unsaved changes" in the
  ActionBar and mount `LeaveGuard`; settings cards register with the
  shell's guard. Dialogs do not guard: Cancel and Escape discard.
- **Hydration.** Text typed into a server-rendered field before the page
  hydrated is kept (`Hydrated` replays it through the field's own change
  handler), so a settings card's Save enables and saves what was typed.
- **Write-only values** (secrets, tokens, webhook URLs) start blank with
  help saying they are set; blank keeps the stored value; removing it is a
  separate action.

## Voice and microcopy

- Sentence case everywhere: titles, buttons, headers, menu items, tabs.
  Proper nouns and acronyms keep their case (HTTP, TCP, AI, Slack, GitHub).
- Buttons are a verb and an object: "Create key", "Send invitation", "Add
  secret", "Schedule window", "Delete organization". Never "OK", "Submit",
  "Continue" alone. A menu item that opens a dialog ends with "…".
- Dialog titles name the thing: "Create an API key", "Invite a member",
  "Replace STRIPE_TEST_KEY". Confirmation titles ask: "Revoke GitHub
  Actions?".
- Card titles name the setting ("Organization name"), descriptions say what
  it changes, hints state the rule ("Use 100 characters at most.") or why
  it is read-only.
- Toasts: object and past participle ("Key revoked", "Name saved").
- Errors say what happened and what to do, in that order, without "Oops",
  exclamation marks or blame, and never "Something went wrong" when the
  server said more. Include the request ID in mono when there is one.
- Deliveries are Queued (`info`), Retrying (`warn`: failed, more attempts
  to come), Delivered (`ok`), Failed (`bad`: gave up) and Not sent
  (`neutral`: on purpose, such as a channel switched off). Channels are
  Healthy (`ok`), Failing (`bad`, from the delivery that gave up until one
  arrives), Untested (`info`) and Off (`neutral`).
- Status words: locations and runners are Online, Never connected,
  Paused; locations also Offline, runners Draining, Disconnected, Lost and
  Removed; checks are Passing, Degraded, Failing, Paused; runs Passed,
  Degraded, Failed; suite runs Running, Failing, Passed, Failed, Not judged,
  Cancelled, and their tests Passed, Flaky, Failed, Muted, Skipped;
  incidents Open, Acknowledged, Resolved; screenshots
  Passed, Changed, New, Missing; reviews Unreviewed, Approved, Rejected.
- Empty states name the next action: "No checks yet. Create one to start
  monitoring a URL."
- Time: relative in lists ("3m ago") with the absolute time in a tooltip;
  absolute in metadata, timelines and exports ("Oct 17, 2026, 12:46:03
  CEST").
- Numbers: a space before units ("238 ms", "12 MB"); uptime with two
  decimals below 100 and never rounded up to 100% after a failure; counts
  in full below 10,000, then "12.4k".
- Ellipsis is the single character "…". No emoji anywhere.

## Icons

lucide-react only. 16px in buttons, inputs, nav, tables and menus; 14px only
beside 12 to 13px text; 20px in empty-state tiles. Default stroke; never
`absoluteStrokeWidth`. Icons take `currentColor`, `muted-foreground` at rest
and `foreground` when active. Check kinds always use the same five icons
(Globe for HTTP, Network for TCP, MonitorPlay for Browser, Gauge for
Performance, Heart for Heartbeat). Icon-only buttons carry an `aria-label`
and a tooltip.

## Accessibility

- **Keyboard.** Everything is reachable in a sensible order: skip link,
  sidebar, top bar, then the page. Dialogs trap focus and return it to the
  trigger; Escape closes menus and dialogs. ⌘K opens Find, ⌘B toggles the
  sidebar; single-key shortcuts act only outside text fields and dialogs.
- **Focus.** Every interactive element shows a ring: registry primitives a
  3px ring at 50% of `ring` (3.04:1 light, 3.31:1 dark, checked by the
  contrast script), app components a 2px solid `ring`. No `outline: none`
  without a replacement. Sticky UI (top bar, ActionBar) never covers the
  focused element; scroll margins keep anchors clear.
- **Contrast.** Measured as above; rerun `bun run contrast` whenever
  `styles.css` changes.
- **Labels.** Every input has a visible label (or a card title that names
  it, with an `sr-only` label); placeholders are examples, not labels.
- **Colour** is never the only carrier of status: every dot and bar has text
  beside it or an accessible name.
- **Tables** use real `th` with `scope`, sortable headers expose
  `aria-sort`, row links are real anchors.
- **Targets** at least 24px; 32px or more on touch screens.
- **Live updates** (SSE) never move focus; new rows do not shift the row
  under the pointer. Toasts are announced politely; a form's error alert
  assertively.
- **Motion** honours `prefers-reduced-motion`.

## Consistency checklist

Before merging a change to a route:

1. The page renders one of the templates above, inside `Page` at the size
   its template names (or `SettingsLayout` or `FormPage`), with one `h1`
   from `PageHeader`, and its route declares `staticData.section` and a
   crumb that matches the H1.
2. No form creates anything from under, above or inside a table. Creating is
   a FormDialog or a `/new` page, chosen by "Modal, page or inline".
3. Dialogs are `Modal`, `FormDialog` or `ConfirmDialog`; no route imports
   `ui/dialog` or `ui/alert-dialog`.
4. Every setting on a settings page is a `SettingsCard`; typed values save
   from the card's footer, disabled until changed; booleans save at once.
5. A form save's error appears in its own surface, never only in a toast.
6. Buttons: at most one primary per surface; Cancel before the primary;
   labels are a verb and an object.
7. Status colours come only from `status.tsx`; no raw palette classes, no
   arbitrary text sizes, no `max-w-*` or page padding in route files.
   Every page fills the box `navigation.test.ts` measures.
8. Every list has empty, filtered-empty, loading and error states; every
   route with a loader has a `pendingComponent`.
9. Screenshots in dark and light at 1280 and 1600 look right: aligned edges,
   the spacing above, no orphan headings, visible focus rings.
10. Keyboard: tab through the page and any dialog it opens; focus is visible,
    trapped in dialogs and restored after.
11. `bun run contrast` passes after any change to `styles.css`.
12. No horizontal overflow at 390px, and none at 1280px with the sidebar
    open.
13. One grid: the H1, the filter bar, the table and every card share the
    page's start edge; nothing is centred on its own inside the default
    width.
14. The top bar's last crumb is plain text equal to the H1; the trail
    starts at the toggle, never centred.
15. No control wraps onto a second line at 1280px: filter bars, page
    actions, ActionBars and table rows stay on one line.
16. No orphan grid items: a grid's item count fills its rows (three
    families of three kinds, two-column rows of two), or it is a list.
17. No reserved empty columns: a panel appears when it has content (test
    results), never as a placeholder.
18. One heading per level: a card or table never repeats the H1 or the
    heading above it; a list page's table has no heading of its own.
19. Table rows are 44px or 36px, one line per cell; headers 36px.
20. Text measures: descriptions and help at most 72 characters wide; form
    fields 42rem; containers (cards, tables, columns) never capped.
21. A row of fields either all have descriptions or none do.
22. One way to do each thing: one table, one filter bar, one date range
    control, one detail sheet, one place for each action.
23. A detail page shows a summary, then DetailTabs; nothing below the
    summary is a vertical run of headed sections, and no panel holds more
    than one kind of thing.
24. Each tab is a child route of the layout route; the index route is the
    default tab with no redirect; an unknown tab and one that does not
    apply show the not-found state in the panel.
25. Switching tabs refetches and remounts nothing above the bar; a tab's
    own filters are its search params and survive a switch away and back.
26. Tabs are links in a `nav` with `aria-current` from the router; a tab
    that does not apply is hidden, and one tab means no bar.
27. The breadcrumb and the H1 name the object, never the tab; the window
    title names the tab.
28. A panel opens with PanelToolbar, never a heading repeating its tab,
    and shows its own empty and pending states.
29. A list's create action has one home at a time: the empty state while
    the list is empty, the header, toolbar or card header once it has
    rows. Every empty state says what the thing is for and offers it.
30. A section's tabs, like its sidebar entry and settings menus, are
    declared in `navigation.ts`, so the sidebar, Find, the project
    switcher and the specs all know them.
