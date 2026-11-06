# Design research for the ferricheck design system

Input for `DESIGN.md`. Sections 1 to 9 were collected 2026-10-17; sections 10 and 11, on Vercel's dashboard and Geist's structure and on a second design system, on 2026-10-29. Every number marked "measured" comes from `getComputedStyle` or `getBoundingClientRect` on the live public page at 1440x900, run through ferridriver. Numbers marked "docs" come from the system's own documentation. Numbers marked "from screenshot" are estimates read off a docs image, so treat them as approximate. Logged-in product UIs (Better Stack, Checkly, Vercel, Sentry, Datadog, Supabase dashboards) were not reachable headless, so those findings come from public docs screenshots or from the vendors' public status pages, which are built with the same design language.

Current ferricheck baseline (`web/src/styles.css`): Geist and Geist Mono variable, `--radius: 0.625rem` (10px), primary `oklch(0.51 0.22 274)`, lucide-react icons, recharts, shadcn `table`, `empty`, `skeleton`, `spinner`, `badge` already installed.

## 1. Type scale

**Vercel Geist (measured on vercel.com/geist/typography, class to computed style):**

| Class | Size / line height | Weight | Letter spacing |
|---|---|---|---|
| text-heading-32 | 32 / 40 | 500 | -1.28px |
| text-heading-24 | 24 / 32 | 500 | -0.96px |
| text-heading-20 | 20 / 26 | 500 | -0.4px |
| text-heading-16 | 16 / 24 | 500 | -0.32px |
| text-heading-14 | 14 / 20 | 600 | -0.28px |
| text-label-14 | 14 / 20 | 500 | 0 |
| text-label-13 | 13 / 16 | 500 | 0 |
| text-label-12 | 12 / 16 | 500 | 0 |
| text-label-14-mono | 14 / 20 | 400 | 0 (Geist Mono) |
| text-label-13-mono | 13 / 20 | 400 | 0 (Geist Mono) |
| text-label-12-mono | 12 / 16 | 400 | 0 (Geist Mono) |
| text-copy-14 | 14 / 20 | 400 | 0 |
| text-copy-13 | 13 / 18 | 400 | 0 |
| text-button-14 | 14 / 20 | 500 | 0 |
| text-button-12 | 12 / 16 | 500 | 0 |

Heading tracking is about -4% of size at display sizes (40px uses -2.4px) and about -2% at 14 to 24px. Body and labels use no tracking. The docs page body text is 14/20/400 (114 of ~200 text nodes), secondary text colour is gray-900 `#4d4d4d`, primary gray-1000 `#171717`. Badges set `font-variant-numeric: tabular-nums` (measured). Vercel's Web Interface Guidelines (docs): "Use `font-variant-numeric: tabular-nums` or a monospace like Geist Mono" for comparisons, a space before units (`10 MB`), and the `…` character.

**Linear (measured on linear.app, the embedded app mock, and linear.app/changelog):** Inter Variable with non-standard weights 510 (labels, nav) and 590 (headings). Sidebar nav label 13px/510. Issue title 20/26.6/590/-0.24px. Section heading 16/28/590. Body in the mock 13/19.5/400/-0.13px. Meta lines 12/16.8/400. Mono is Berkeley Mono for issue IDs (`DRV-8852`) and inline code (103 of 500 text nodes on the home page). Changelog headings 32/36/590/-0.704px and 24/31.92/590/-0.288px. Linear's redesign post (docs): Inter Display for headings, regular Inter elsewhere. The Linear status page (incident.io) uses 14/20/400 with -0.07px, and 12/16/500 for meta.

**Better Stack status page (measured):** body 13/19.5, labels 13/19.5/500, service name 15/22.5/500, headline 32/35.2/700, meta 12/18/500. Notably small: 13px base.

**Grafana (measured on play.grafana.org):** 14/22/400 with +0.15px tracking, secondary 12/18/400, page title 28/32/400, panel title 14/500.

**IBM Carbon productive set (docs):** label-01 12/16/400/+0.32px, body-compact-01 14/18/400/+0.16px, body-01 14/20/400, heading-compact-01 14/18/600, heading-01 14/20/600, heading-03 20/28/400, heading-04 28/36/400, heading-05 32/40/400, code-01 12/16 mono. Productive (14px base, fixed headings) is for product UI; expressive (16px base, fluid headings) is for marketing.

**GitHub Primer (docs):** title large 32 at 1.5 / 600, title medium 20 at 1.625 / 600, title small 16 at 1.5 / 600, body medium 14 at 1.5, body small 12 at 1.625, caption 12 at 1.25 / 400, code block 13 at 1.5. Line heights align to a 4px grid.

**Consensus / recommendation.** 14px is the product body size everywhere except Better Stack (13) and Linear (13 in dense app chrome). Use Geist's scale nearly verbatim since ferricheck already ships Geist: body 14/20/400, dense body 13/18, labels 13/16/500 and 12/16/500, page title 24/32/600 at -0.96px (Geist docs pages use 600 for page h2), section title 16/24/600 at -0.32px, card title 14/20/600 at -0.28px. No size above 32 in the app. Only three weights: 400, 500, 600. Geist Mono 12 or 13 for run IDs, request IDs, URLs, status codes, durations in tables, and code. Apply `tabular-nums` to every number that sits in a column, a stat tile, or a ticking timer, and in badges.

## 2. Spacing and density

**Geist (measured CSS custom properties on vercel.com):** base `--geist-space: 4px`, scale 4, 8, 12, 16, 24, 32, 40, 64, 96, 128, 192, 256. Named sizes: `--geist-space-small 32px`, `medium 36px`, `large 40px` (control heights), `--geist-gap 24px`, `gap-half 12px`, `gap-quarter 8px`, `--geist-gap-section 32px`, `--geist-page-margin 24px`, `--geist-page-width 1200px`, `--ds-page-width 1400px`. Popover: padding 6px, row height 36px, row radius 6px, row padding `0 8px`. Form font 14px at 36px height, 16px at 40px.

**Geist controls (measured):** buttons small 32h, padding 0 6px, 14/500, radius 6; default 36h, padding 0 10px, radius 6; large 40h, padding 0 14px, 16px text, radius 8. Inputs 32 / 36 / 40h, padding 0 12px. Badges 20h (11px/500, padding 2px 8px, +0.2px tracking), 24h (12px, padding 2px 12px), 32h (14px). Status dot 10px.

**Linear (measured):** sidebar nav rows 28h, padding 0 7px, radius 8, icon 14px. Status-page buttons 34h, padding 6px 10px, 14/500, radius 6.

**Grafana (measured):** sidebar nav items 32h at 14px, buttons 32h radius 6, list rows about 40px (from screenshot).

**Primer (docs):** scale 2, 4, 6, 8, 12, 16, 20, 24, 28, 32, 36, 40, 44, 48, 64, 80, 96, 112, 128. Controls xsmall 24, small 28, medium 32, large 40, xlarge 48; inline padding 12 normal. Stack gap condensed 8, normal 16, spacious 24. Overlay padding 16, radius 6, offset 4. Radius small 3, default 6, large 12.

**Carbon (docs):** 2, 4, 8, 12, 16, 24, 32, 40, 48, 64, 80, 96, 160. **Atlassian (docs):** 8px base, tokens 2, 4, 6, 8, 12, 16, 20, 24, 32, 40, 48, 64, 80; 0 to 8 inside compact components and table cells, 12 to 24 for button padding and larger components, 32 to 80 for page structure.

**Consensus / recommendation.** 4px base, with the working set 4, 8, 12, 16, 24, 32, 48. Control heights: sm 32, md 36 (default), lg 40, matching Geist and shadcn's `h-8 / h-9 / h-10`. Icon-only buttons square at the same heights. Sidebar nav rows 28 to 32. Menu rows 32 to 36. Page padding 24 (32 at 1280 and up), 24 between stacked cards, 32 between page sections, 8 to 12 inside toolbars. Radius: 6 on controls, 8 on cards and table containers, 12 on dialogs and popovers; pills at 9999. The current 10px `--radius` is rounder than every reference measured (Geist 6, Primer 6, Grafana 6, Linear 6 to 8).

## 3. Page structure

**Grafana alert rules list (screenshot, measured):** 48px top bar with breadcrumb (`Alerts & IRM > Alerting > Alert rules`) and global search on the right. Left sidebar about 320 wide, nested, with active item marked by a 2px orange left bar. Page title 28/32/400, one-line muted description below, overflow "More" button right-aligned on the title row. Underline tabs below the header (2px orange indicator). Then a full-width search input with "Saved searches" and a Grouped/List segmented toggle, and a filter column about 232 wide on the left of the results.

**Sentry issues list (docs screenshot):** title "Feed" with a single icon action at the right. A toolbar row of joined dropdowns (project, environment, date range "90D") on the left, sort dropdown and primary "Save As" on the right. A full-width token search bar under it. Then the table.

**Sentry issue detail (docs screenshot):** breadcrumb (`Issues > JAVASCRIPT-SHGH`), title made of bold type plus muted message, culprit line under it with a red dot. Top-right summary numbers (Events 678, Users 320). A separate workflow bar (Resolve primary with split menu, Archive, bell, overflow) with priority and assignee pickers on the right. Content left, a right rail about 290 wide for metadata and activity (Last seen, First seen, Issue tracking, Activity, People).

**Datadog Synthetics (docs screenshots):** product name plus top tabs (Tests, Results Explorer, Test Coverage, Dashboards) with a primary "New Test" at the far right. Time picker with explicit timezone label (`UTC-05:00`, `Past 1 Week`) right-aligned on the second row. Facet sidebar about 285 wide on the left of a dense table. The API run detail uses a header strip of chips (status, time, duration, location, run type) with "Declare Incident" and previous/next arrows on the right, then a label/value grid (URL, resolved IP, DNS server, HTTP version), tabs, a timing waterfall, collapsible "Assertions (3)" and "Response Details" sections.

**Checkly (docs screenshots):** check editor header is an inline-editable title with toggles (Activated, Muted) and Settings / Create check on the right. Public dashboard: one card per check, left side name, last-run time and tags, right side three stat columns (Availability, P95, P99).

**Better Stack app (from the screenshot on betterstack.com/uptime, small):** back link "Monitors", monitor URL as title with a green status dot, subtitle "Up · Checked every 30 seconds". Below it sits an action row of text buttons (Send a test alert, Incidents, Pause this monitor, Configure). Then three stat cards (Currently up for, Last checked, Incidents) and a response-time chart with a Day / Week / Month / Quarter segmented control.

**Content widths (measured):** Geist page width 1200 (marketing) and 1400 (dashboard), margin 24. Status pages: Linear and Supabase 670, Checkly about 760, Better Stack 820, Vercel and Sentry 850. Geist docs content 862.

**Settings:** not observed directly in a live product this session (all behind login). Grafana uses the nested left sidebar for its administration area; Primer documents SplitPageLayout with a left pane for settings-like pages. Treat this as a recommendation from docs, not an observation.

**Consensus / recommendation.** Header anatomy, top to bottom: breadcrumb (13px muted, only on detail pages), title row (24px title, optional leading status dot or icon, trailing badge, actions right-aligned with at most one primary), one-line description or meta row (13px muted: URL, interval, regions, last run), then underline tabs flush with the header bottom border. Lists: toolbar row with search left (min 240 wide), filters as compact dropdowns, sort and view toggles right; no separate filter column until filters exceed four. Detail pages: stat strip of 3 to 4 tiles, then chart, then tabs (Overview, Runs, Incidents, Settings), right rail about 300 wide only for incident and run detail where metadata is long. Dashboard and list content at max 1400; settings and forms at max 768 inside a left-nav layout (nav about 200 wide) rather than tabs once there are more than five sections. Public status pages at 720 to 850.

## 4. Status, incidents and time series

**Uptime bars (measured on public status pages):**

| Source | Bars | Bar width | Gap | Height | Radius | Operational colour |
|---|---|---|---|---|---|---|
| Better Stack | 90 | 7.56 | 1 | 32 | 1px, outer ends 4px | `rgb(5,150,105)` |
| Checkly (is.checkly.online) | 90 | 7.36 | 1 | 32 | 2px | `rgb(39,164,104)` |
| GitHub (Atlassian Statuspage) | 90 | 3 | 2 | 34 | 0 | `rgb(40,167,69)` |
| Vercel (Statuspage) | 90 | 5.69 | 3.79 | 34 | 0 | `rgb(0,112,243)` blue |
| Sentry (Statuspage) | 90 | 5.41 | 3.61 | 34 | 0 | `rgb(77,199,113)` |
| Linear (incident.io) | 91 | 4.76 | 2.23 | 15.23 | 0 | `rgb(31,163,130)` |
| Supabase (incident.io) | 31 | 18.21 | 2.31 | 15.23 | 0 | `rgb(36,193,154)` |

Bars stretch to fill the track (634 to 850 wide), so width is derived, not fixed. Labels under the track: "90 days ago" left, "Today" right (Better Stack, Checkly, GitHub). Uptime percentage on the right of the service name: "100% uptime", "99.52% uptime", "99.93% uptime" (two decimals once below 100). Degraded and outage colours: Linear amber `rgb(245,158,11)` and red `rgb(239,68,68)`; Supabase amber `rgb(251,191,36)` and red `rgb(248,113,113)`; Statuspage interpolates continuously from green through yellow and orange to red by downtime fraction (measured colours such as `rgb(160,170,29)`, `rgb(225,85,26)`). Checkly draws a degraded day as a grey bar with a small amber segment at the bottom. No data: Supabase uses `rgb(247,247,248)` on white, a near-invisible empty slot; Linear shows grey. Tooltips on hover: Better Stack 13px, padding 6, radius 12, white, about 400 wide, "Oct 12, 2026 · Operational"; Linear "Mon, Oct 12, 2026" then a green check and "No incidents"; GitHub "12 Oct 2026" then "No downtime recorded on this day."

**Status colour semantics.** Better Stack and Checkly status pages use one colour in normal operation (green) plus amber and red. Geist status dot (measured, 10px circles): Queued and Canceled grey `rgb(234,234,234)`, Building amber `rgb(245,166,35)`, Error red `rgb(238,0,0)`, Ready teal `rgb(80,227,194)`. Vercel uses blue for "operational", not green. Datadog uses solid filled uppercase badges (green PASSED, red FAILED). Atlassian lozenge (docs): semantic colours only for status, sentence case, max width 200px with truncation, non-interactive, never colour alone. Better Stack's incident pill "Resolved" is a green tint background with green text.

**Incident timelines (Better Stack, screenshot):** month cards, a grey date band per day ("Sep 04, 2026" left, "1 incident" right), incident title with status pill right-aligned, then the latest update in a grey inset card: bold status ("Resolved") plus absolute time ("Sep 6, 2026 at 9:13pm CEST"), body text, and a vertical rail with status icons. Older updates collapse into "3 previous updates". Empty month reads "No incidents reported" with a grey check.

**Latency and time-series charts.** Vercel Observability (docs screenshot): three horizontal gridlines only (0, mid, max), no vertical gridlines, abbreviated y labels (150k, 300k), x labels only at the ends ("1 day ago", "Now"), legend as coloured dots top-right of the card, step lines with about 10% area fill, 2XX blue, 4XX amber, 5XX red. Grafana: five y ticks, x ticks every 5 minutes as `HH:mm`, faint gridlines on both axes, legend at the right with 2px line swatches. PostHog: dashed horizontal gridlines and one rotated label per day across 90 days, which is unreadable and worth avoiding. Checkly dashboard: one bar per recent run with height equal to response time and colour equal to result; P95 and P99 shown as large numbers with the unit smaller and lighter ("5.02 s", "500 ms") and a delta chip (red "+0.1%", green "-0.1%"). Datadog HTTP run: timing waterfall with rows DNS, Connection, SSL, Time to first byte, Download, each with a percentage, a mini bar and a ms label, ticks every 50 ms. Sentry: a grey sparkline of events per bucket in the table with the max value labelled. Explicit p50 and p95 lines on one chart were not observed in any reachable source; Checkly reports percentiles as numbers instead.

**Consensus / recommendation.** Five status colours at most: success (green), degraded (amber), failure (red), info or in-progress (blue), neutral (grey for paused, pending, no data). Brand indigo is never a status colour. Use a 6 to 8px dot with a text label in tables and nav, a tinted pill (sentence case, 20 to 24 high) for incident and run state, and never solid saturated badges like Datadog's. Uptime bar: 90 days, 32 high, 1 to 2px gap, 2px radius, bars flex to the container, no-data in the neutral step-3 grey so missing data never reads as green, degraded days amber, outage days red (no continuous interpolation; it is unreadable for colour-blind users), tooltip with date, status, uptime percentage and incident links. Latency chart: p50 as a solid line, p95 as a thinner or dashed line of the same hue, three to four horizontal gridlines, no vertical gridlines, endpoint x labels plus hover crosshair, tooltip with absolute time, region and both percentiles in tabular mono. HTTP run detail: a Datadog-style phase waterfall.

## 5. Tables

**Geist table (measured):** header 36h, 14/20/500, colour gray-900 `#4d4d4d`, sentence case, padding 0 8px. Body rows 40h, cells padding 10px 8px, 14/20/400. Striped variant uses `rgb(250,250,250)` (background-200) on alternating rows, with 6px radius on the row ends. Docs tables in Geist use 56h header rows for prose content.

**Carbon (docs):** rows 24, 32, 40, 48, 64; header height matches row size; 16px padding between columns; column header 14/600; body 14/400; zebra uses `$layer-accent`.

**Primer data table (docs):** right-align numbers and use `tabular-nums`. Prefer wrapping to truncation; truncate only with fixed widths and show full text in a tooltip. Empty cells stay blank (no "-" or "x"). Pagination starts at 20 rows. Skeleton rows match final content so height does not change. One column is sorted by default. A single row action goes in the last column without a header; more actions go in a menu.

**Sentry issues (docs screenshot):** title-case headers ("Last Seen", "Events"), about 95px two-line rows (title, message, meta line with project ID and route), full-width row dividers, no zebra, relative times underlined (hover reveals absolute), numbers abbreviated (462k, 8.3k) and right-aligned, checkbox column. **Datadog (docs screenshot):** uppercase 12px headers, rows about 37 high, absolute timestamps `Feb 24 14:08:27`, sortable header with an arrow, mono-like IDs, long location truncated with an ellipsis. **Vercel Observability:** sentence-case headers with sort chevrons, numeric columns right-aligned, inline proportional bar behind the number.

**Consensus / recommendation.** Header: 12 or 13px/500, sentence case, muted foreground, 36 high, a bottom border only. Rows: 40 default, 32 compact (run history), hairline row dividers, no zebra, hover background at neutral step 2. Numbers right-aligned in tabular Geist Mono with units ("238 ms", "99.98%"). The whole row is a link when it opens one entity, with a real `<a>` on the primary cell and the row hover as the affordance; secondary actions stay in a trailing overflow menu. Truncate URLs and names in the middle or end with a tooltip, never wrap IDs. Sticky header inside the scroll container for lists over one screen. Cursor pagination at 25 or 50 per page with "Previous / Next" and a count, no page numbers.

## 6. Empty, loading and error states

**Geist empty state (docs page, screenshot):** four variants: blank slate (first run), informational (with CTA and docs link), educational, guide. Layout: 40px icon tile, title 14/500, one-line description, at most one primary CTA plus one secondary ("Three CTAs is a smell"), and a "Learn more" link. Rules: no-results for filtered lists, permission and tier denials full-page, error variant pairs the message with a copyable request ID and a "Try Again" button, quote the user's query (`No logs match "{query}". Clear the filter to see all logs.`), onboarding bodies name the action that creates the first item. Geist puts titles and CTAs in Title Case and bans "Get Started", "Continue" and "OK".

**Atlassian (docs):** titles short, sentence case, no punctuation except questions; body one or two sentences, gives the reason and the next step, never repeats the title; CTA starts with an imperative verb ("Create", "Try", "Remove") and is one or two words; never a dead end.

**Primer blankslate (docs):** visual, heading, description, one primary action, optional secondary as a text link ("Learn more about X"); border off by default, on when sharing a page with other content; reduced spacing in narrow containers.

**Loading (Vercel guidelines, docs):** show-delay about 150 to 300 ms and minimum visible time about 300 to 500 ms for spinners and skeletons; skeletons mirror final layout exactly; loading buttons keep their label and add an indicator; progress labels end with an ellipsis ("Saving…"). Geist skeleton docs show skeletons wrapping real content, leaving buttons visible ("Not hidden by skeleton").

**Consensus / recommendation.** Skeletons for anything with known layout (tables, stat tiles, charts), with the same row height so nothing shifts; a spinner only inside buttons and for actions under 2 s; both behind a 200 ms show-delay. Empty states: icon, title, one sentence, one primary action, optional docs link, centred in the region they replace. Copy patterns: first use "No checks yet" + "Create a check to start monitoring a URL." + "Create check"; filtered "No checks match \"api\"" + "Clear filters"; error "Couldn't load runs" + the reason + "Try again" + request ID in mono.

## 7. Colour

**Geist light (measured):** gray 100 to 1000 is pure neutral HSL lightness 95, 92, 90, 92, 79, 66, 56, 49, 30, 9 (%). gray-alpha uses black at 5%, 8%, 10%, 8%, 21%, 34%, 44%, 51%, 70%, 91%. Background-100 white, background-200 `#fafafa`. Borders measured at `rgb(235,235,235)` (gray-alpha-400, 8% black) and `rgb(230,230,230)`. Card borders are often drawn as `box-shadow: 0 0 0 1px #00000014` (`--ds-shadow-border-base`). Shadows are faint: small `0 2px 2px #0000000a`, medium adds `0 8px 8px -8px #0000000a`, large `0 8px 16px -4px #0000000a`. Focus ring `0 0 0 2px bg, 0 0 0 4px blue-700`.

**Geist dark (measured):** background-100 `hsl(0 0% 4%)`, background-200 black, gray 100 to 400 at 10, 12, 16, 18%, gray-1000 93%. Borders white at 9% to 14% alpha. Status page dark (vercel-status.com) uses `oklch(0.3012 0 0)` borders on black.

**Linear dark (measured on linear.app):** page `rgb(8,9,10)`, raised panel `rgb(15,16,17)`, further surfaces `rgb(28,28,31)` and `rgb(35,37,42)`, borders `rgba(255,255,255,0.08)` (66 instances), `0.05` and `0.12`. Text primary `rgb(247,248,248)`, secondary `rgb(208,214,224)`, tertiary `rgb(138,143,152)`, quaternary `rgb(98,102,109)`: four text levels. Brand indigo `rgb(94,106,210)` appears once on the changelog page. The redesign post (docs): themes generated in LCH from three inputs (base, accent, contrast) instead of 98 variables, elevation built from black and white opacities, and "limited blue chrome" for "a more neutral and timeless appearance".

**Grafana dark (measured):** canvas `rgb(17,18,23)`, panel `rgb(24,27,31)` with `1px rgba(204,204,220,0.12)` border and 10px radius, text `rgb(204,204,220)` and 65% alpha for secondary.

**Radix scale (docs):** 1 to 2 app and subtle backgrounds; 3, 4, 5 component background normal, hover, pressed; 6 non-interactive borders; 7 interactive borders; 8 strong borders and focus rings; 9 solid; 10 solid hover; 11 low-contrast text (APCA Lc 60 on step 2); 12 high-contrast text (Lc 90 on step 2). Step 9 takes white text except Sky, Mint, Lime, Yellow, Amber, which need dark text.

**Atlassian elevation (docs):** sunken, default, raised, overlay. In dark mode "the higher the elevation, the lighter the surface looks"; raised and overlay still pair with shadows. **Supabase (docs):** "Use accent text colors sparingly to avoid visual overload"; separate surface tokens 100, 200, 300 and border, border-strong, border-stronger.

**Consensus / recommendation.** Build a 12-step neutral with Radix semantics in OKLCH, with a hue of about 270 at chroma 0.005 to 0.015 so it sits next to indigo without reading blue. Three text levels (12, 11, and a step-10 tertiary for timestamps), two border levels (6 for dividers, 7 for inputs). Indigo appears on the primary button, focus ring, selected nav item, links and the chart's first series, and nowhere else; status colours carry meaning. Dark mode: three surfaces (page, raised card, overlay) each a few L points lighter, separated by 1px white-alpha borders at 8 to 12%; shadows only on overlays. Light mode: white cards on a `#fafafa`-equivalent page with 1px borders, shadows reserved for popovers and dialogs.

## 8. Voice and microcopy

**Case.** Sentence case: Linear ("Report a problem", "Subscribe to updates", "My issues"), Better Stack ("Get in touch", "Previous incidents", "No incidents reported"), Supabase, Checkly status ("All systems operational"), Atlassian and Primer guidance. Title Case: Vercel's guidelines ("Headings and buttons use Title Case") and Atlassian Statuspage ("All Systems Operational"). Uppercase: Datadog headers and badges, Checkly dashboard stat labels. Sentence case is the majority and matches Linear.

**Button verbs.** Verb plus noun, specific: "Create check", "Subscribe to updates", "Send a test alert", "Pause this monitor", "Declare Incident", "Resolve", "Archive". Vercel bans vague labels ("Continue"); Atlassian bans "OK".

**Timestamps.** Relative in lists: Sentry compact ("17s ago", "4mo"), Linear "2min ago", Checkly long form ("1 minute ago", "about 10 hours ago"). Absolute for events of record: Better Stack incident updates "Sep 6, 2026 at 9:13pm CEST", "Last updated on Oct 17, 2026 at 12:46pm CEST"; Datadog run tables `Feb 24 14:08:27` with the timezone shown on the picker (`UTC-05:00`). Primer relative-time defaults to relative within 30 days, then "on Jan 2, 2020", with the full timestamp in a title tooltip.

**Numbers.** Abbreviated counts (Sentry 462k, 8.3k; Vercel 210k). Durations with a space and unit in most places (Datadog "538 ms", Checkly "5.02 s"), though Vercel's own chart table omits the space ("746ms") against its guidelines. Uptime with up to three decimals (Checkly "99.896 %", Linear "99.52%").

**Recommendation.** Sentence case everywhere including buttons and table headers; no uppercase labels. Buttons are verb plus object. Relative time in lists and stat tiles ("3m ago") with the absolute time in a tooltip; absolute time with timezone in run detail, incident timelines and exports (`Oct 17, 2026, 12:46:03 CEST`, 24-hour clock optional by locale). Durations: `ms` below 1 s with no decimals, then `s` with two decimals; always a space before the unit. Uptime: two decimals, never round up to 100.00% when any failure occurred. Counts: full numbers below 10,000, then `12.4k`.

## 9. Icons

**Geist (measured on vercel.com/geist/icons):** 16x16 viewBox, filled `currentColor` paths (not strokes); 34 of 40 visible icons render at 16px, others at 14 and 20. **Linear (measured):** nav icons 14px next to 13px labels, meta icons 16px. **Grafana:** 16px. **Lucide (docs):** 24x24 canvas, 2px centred stroke, round caps and joins, 2px corner radius, 1px minimum padding; at 16px the 2px stroke renders at about 1.33px, close to Geist's visual weight.

**Recommendation.** Stay on lucide-react. 16px in buttons, inputs, nav and table actions; 14px only beside 12 to 13px meta text; 20px for empty-state tiles. Keep the default scaling stroke (do not set `absoluteStrokeWidth`), so 16px icons draw at 1.33px and match Geist text weight. Icons inherit `currentColor`, muted by default and full foreground on hover or active.

## 10. Vercel's dashboard and Geist, second pass (2026-10-29)

The first pass took Geist's numbers but kept a dense, indigo, 13px system,
and the result read as cramped and generic. This pass reads Geist for its
structure: how its materials, settings cards, modals and navigation are put
together. Numbers come from the Geist pages and from the compiled CSS those
pages ship (marked "CSS"); dashboard behaviour that needs a login is marked
"from the changelog" or "recollection".

**Colour** (https://vercel.com/geist/colors).
- Ten scales (backgrounds, gray, gray-alpha, blue, red, amber, green,
  teal, purple, pink). Every scale except backgrounds runs 100 to 1000 by
  role, not by lightness: 100 to 300 are component backgrounds (default,
  hover, active), 400 to 600 borders (default, hover, active), 700 and
  800 high-contrast fills, 900 secondary text and icons, 1000 primary text.
- Background 1 is the page and every surface on it; Background 2 is "used
  sparingly when a subtle background differentiation is needed".
- Greys are pure (no hue). From the CSS, dark: background-100 #0a0a0a,
  background-200 #000, gray-100 #1a1a1a, gray-400 #2e2e2e, gray-900
  #a1a1a1, gray-1000 #ededed. Light: background-100 #fff, background-200
  #fafafa, gray-100 #f2f2f2, gray-400 #ebebeb, gray-1000 #171717.
- Blue-700 (`212 100% 48%`, the classic #0070f3) is the brand and the
  focus colour; blue-900 is link text (`211 100% 42%` light, `210 100% 66%`
  dark). The primary button is gray-1000 on background-100, not blue.
- Focus ring (CSS): `0 0 0 2px var(--ds-background-100), 0 0 0 4px
  var(--ds-focus-color)`.

**Type** (https://vercel.com/geist/typography, CSS). Headings are 600
with tight tracking: 32/40 -1.28px, 24/32 -0.96px, 20/26 -0.4px, 16/24
-0.32px, 14/20 -0.28px. Label 14/20 is "the most common text style of all",
label 13/16 a secondary line, label 12/16 tertiary in busy views. Copy
14/20 is the default paragraph, copy 13/18 "where space is a premium".
Buttons are 14/20 at 500. Inputs use 16px below 401px wide, so iOS does
not zoom.

**Materials** (https://vercel.com/geist/materials, CSS). Surfaces are
background-100 plus a shadow ring rather than a border. Base and small
radius 6px; medium, large, menu and modal 12px; fullscreen 16px. Menu and
modal shadows stack a 1px border ring, `0 1px 1px` and two soft drops
(`0 4px 8px -4px`, `0 16px 24px -8px` for menus; `0 8px 16px -4px`,
`0 24px 32px -8px` for modals) at 2 to 6% black in light, much darker in
dark mode.

**Spacing and size** (https://vercel.com/geist/grid, CSS). 4px base;
gap 24, half-gap 12, quarter-gap 8. Controls 32 (small), 36 (medium,
default), 40 (large). Page width 1400px with 24px margins.

**Settings card, the Fieldset** (https://vercel.com/geist/fieldset). "Groups
related form controls inside a bordered card with optional footer
actions." Rendered: a base material, content at 20px padding with the title
in heading-20 and a copy-14 gray-900 subtitle, the controls, then a footer
at least 56px tall on background-200 with a 1px top border. Helper text or
a docs link sits at the start of the footer, the actions (a small primary
"Save") at the end. Error and warning footers tint red or amber; a locked
card says why in the footer. Cards stack 24px apart. "Disabled until
changed" is not in the docs; it is how the dashboard behaves
(recollection), and it conflicts with the guidelines' "keep submit enabled
until submission starts", which is written for full forms.

**Booleans** (https://vercel.com/geist/toggle). A toggle is "a single
boolean setting that takes effect immediately" and confirms with a toast;
"add a form footer with a Save step only when the setting needs an
explicit save."

**Modal** (https://vercel.com/geist/modal,
https://vercel.com/geist/destructive-action-modal). Header (title,
subtitle), body, and a sticky actions footer: Cancel (secondary) at the
start, the primary at the end. Escape and outside click dismiss a
non-destructive modal; focus is trapped and returned to the trigger.
Destructive confirmations always use a modal, focus Cancel by default,
title and primary share the verb and noun, the body ends with "This cannot
be undone.", the error stays inside the open modal, and a high-stakes one
asks to type the resource's name ("To confirm, type …") with the input
autofocused and `translate="no"`.

**Sheet** (https://vercel.com/geist/sheet). For inspecting a row while the
page stays usable: non-modal by default, from the right, explicit close.
Never for a destructive confirmation.

**Choicebox** (https://vercel.com/geist/choicebox). Two to six options as
tiles, each a title and a sentence, the selected one marked in its corner.

**Lists** (https://vercel.com/geist/table, https://vercel.com/geist/entity).
Missing values are an em dash or blank, never "N/A"; numbers tabular;
an empty list shows an empty state outside the table; a row with one
action is an Entity with the action at its end and more in a dots menu.

**Feedback** (https://vercel.com/geist/toast, https://vercel.com/geist/note,
https://vercel.com/geist/empty-state, https://vercel.com/geist/error).
Toasts confirm one completed thing ("Domain added") and are never the only
copy of an error. Notes are inline and persistent with at most one action.
Empty states are an icon, a title, one sentence and one primary action; a
filtered empty state quotes the query. Errors never say "Something went
wrong".

**Guidelines** (https://vercel.com/design/guidelines). Every control has a
label; Enter submits a form whose only control is the field; on submit,
focus the first error; warn before navigation loses data; loading buttons
keep their label; spinners wait 150 to 300ms and stay at least 300ms;
focus rings are never obscured by sticky UI; filters and tabs live in the
URL; `color-scheme` matches the theme.

**Navigation** (https://vercel.com/changelog/dashboard-navigation-redesign-rollout).
Since February 2026 the dashboard's tabs are a resizable, hideable
sidebar; the same items at team and project level; universal search in
every page; settings open from the sidebar and their sections replace it
(recollection, matched by the owner's screenshots: team switcher at the
top, Find, items with chevrons for sub-menus, the user at the bottom, a
top bar with a centred title and "Create New").

**Font licence** (https://github.com/vercel/geist-font). Geist and Geist
Mono are under the SIL Open Font License 1.1 (`LICENSE.txt`, "Copyright (c)
2023 Vercel, in collaboration with basement.studio"), with no Reserved Font
Name. They may be bundled and self-hosted, which `@fontsource-variable/geist`
and `@fontsource-variable/geist-mono` do; the fonts may not be sold on their
own.

**What ferricheck takes.**
- Pure greys on Geist's roles; the primary button as the highest-contrast
  neutral; blue only for links, focus and selection.
- 14/20 body and controls; 24px page titles, 20px card titles, 16px section
  headings, all 600 with Geist's tracking.
- The Fieldset as the settings card, including the footer strip, helper
  text at its start and a small Save at its end.
- Immediate booleans; explicit Save only for values typed in.
- Modal anatomy, Cancel at the start and the primary at the end, focus on
  Cancel for destructive confirmations, type-to-confirm for the worst ones.
- Menu and modal materials for overlays; lines, not shadows, in the page.
- The sidebar that swaps to the settings menu, with Find and the user menu
  in it, and a top bar with Create at the end. (Its centred title was a
  recollection, not a source; section 12 replaces it with a trail from
  the start edge.)

**What it does not.** Geist's blue primary buttons in marketing, its
animated status dots (ferricheck's never move), title case labels
(ferricheck is sentence case throughout), and its 1400px page width (lists
stay at 1184px of content so rows remain scannable).

## 11. A second design system, read for structure (2026-10-29)

The owner's other product has a design system built on the same stack
(shadcn primitives wrapped by a product-owned component layer, Tailwind v4,
TanStack). Nothing from it is copied: names, branding and copy are its own.
These are the ideas taken.

- **Two layers of components.** Vendor primitives are never edited; a
  product layer wraps them and is the only thing pages import for anything
  with behaviour (dialogs, settings sections, fields). ferricheck already
  had `components/app`; the rule that pages never import the dialog
  primitives directly comes from here.
- **A settings section is its own form.** Each card submits only its own
  fields, disables its controls while saving, and registers whether it is
  dirty with the page, so one unsaved-changes guard asks once however many
  cards hold edits. ferricheck's `SettingsShell` and `SettingsCard` do the
  same.
- **Dirty tracking by snapshot.** Comparing the draft with the saved value
  (serialised) rather than tracking touched fields, so reverting an edit
  makes the card clean again.
- **One dialog contract for forms.** Close is blocked while a submit runs,
  the server's error appears at the top of the body, and focus moves to the
  first invalid field afterwards. The other system repeated this in three
  components; ferricheck puts it in `FormDialog` once.
- **Confirmations that stay open on failure,** with the spinner on the
  confirm button and the destructive colour used only there.
- **Mutations marked as having an inline error** skip the global toast,
  which ferricheck's `useAction({ inline: true })` already did.
- **Server-read sidebar state.** The collapsed state is read from its cookie
  while rendering on the server, so a collapsed sidebar does not open and
  close on load.
- **Field widths by expected answer** (a name wider than a code), used here
  for single-input settings cards (`max-w-sm`).
- **Documentation as one rulebook** that cites the public system each rule
  comes from and says which wins when they disagree.

What was not taken: literal sizes repeated as utility classes rather than
tokens, colour roles without measured contrast, a theme choice kept only in
local storage (ferricheck keeps it on the account), and a sheet for every
short form (ferricheck uses a centred modal, as Geist does, and keeps
sheets for inspecting).

## 12. Top bar, tables and the create flow, third pass (2026-10-29)

The second pass left three defects the owner named: the breadcrumb centred
in the top bar, tables that stacked two lines per cell inside a card that
repeated the page title, and a check form split between a form column and
an empty test column. This pass read primary sources for each before
designing. Repositories were cloned and read from disk (shadcn/ui,
primer/design, primer/react, radix-ui/themes); dashboards that need a login
are described from their public docs, and anything not verified from a
source is marked "unverified".

### Top bar and breadcrumbs

- **shadcn/ui sidebar-07 and sidebar-08** (`apps/v4/registry/new-york-v4/blocks`):
  the inset header is `h-16` (`h-12` collapsed), `gap-2 px-4`, holding the
  `SidebarTrigger` (`-ml-1`), a 16px vertical separator, then the
  `Breadcrumb` at the start edge. The first crumbs are hidden below 768px.
  No actions live in the bar. It lines up with the sidebar header because
  the header is the same height.
- **shadcn/ui dashboard-01** puts the page title (`h1 text-base
  font-medium`) in a 48px bar with actions at `ml-auto`, and no breadcrumb.
  **sidebar-16** runs a 56px sticky bar over the whole width.
- **shadcn/ui Breadcrumb**: chevron separators at 14px, the last item a
  `span` with `aria-current="page"`, not a link.
- **Primer Breadcrumbs** (primer.style/components/breadcrumbs, its CSS): the
  separator is a slash (a border rotated 15deg); "the last item as the
  user's current context"; long trails collapse into a menu; on narrow
  viewports one parent link replaces the trail. Crumb text "should match
  the heading element".
- **Primer PageHeader** (primer.style/components/page-header): where the
  breadcrumb sits in the same header as the title, the title is the last
  segment and is not repeated as a crumb. Its DataTable guidance: "Don't
  repeat or rephrase the title in the page header as the table title."
- **Vercel dashboard** (changelog 2026-01-22 and 2026-02-26): the scope
  selector sits top left; page actions such as Create Deployment sit in
  the page header row (unverified: slashes between scopes). **Linear**
  keeps identity at the top left and Display options top right.

Options considered:

1. Trail centred (the second pass, from a recollection of Vercel): reads
   as a window title, detaches from the sidebar it continues, and moves
   with the width of the actions beside it. Rejected; no source does it.
2. Page title in the bar with actions (dashboard-01): loses the way up for
   detail pages three levels deep (Checks / Checkout API / Edit check).
3. Trail from the start edge after the toggle (sidebar-07, Primer, GitHub).
   **Chosen.** It continues the sidebar's reading line, it is the shape in
   every source that shows a trail, and the last crumb as plain text
   follows both shadcn and Primer.

Separator: a slash, as Primer and GitHub draw it and as a path reads; it
is lighter than a chevron at 14px. Height: 56px, the second pass's value
and sidebar-16's, matched by giving the sidebar header the same 56px and a
bottom line, so both lines meet.

The H1 repeats the last crumb, word for word. Primer's rule against
repeating applies to a trail inside the same header as the title; here
the trail is sticky chrome that stays in view after the H1 scrolls away,
and the H1 carries the description, the status lead and the page actions.
Making them identical turns the repetition into a checkable rule (crumb
text equals the H1, as Primer asks) instead of two names for one page.

Page actions stay beside the H1 (Vercel, Primer PageHeader.Actions); the
bar holds only what is global: the live indicator and Create.

### Tables and filter bars

- **Primer DataTable** (CSS, 12px text, 20px line height): condensed 28px
  (4x8 padding), normal 36px (8x12), spacious 44px (12x16). Headers are
  semibold on a muted fill, sentence case. Numbers right-aligned in
  tabular figures; empty cells blank.
- **Radix Themes Table**: size 1 is 36px (8px padding), size 2 is 44px
  (12px), size 3 is 48px at 16px text.
- **shadcn/ui Table**: header 40px, cells `p-2` at 14px, about 36px rows.
  dashboard-01 sticks the header (`sticky top-0 bg-muted`) and opens a row
  in a drawer from the right.
- **shadcn/ui tasks example**: a toolbar of search (`w-[150px]
  lg:w-[250px]`), dashed outline buttons with a PlusCircle per facet
  (`h-8 border-dashed`), the chosen values after a separator (two by name,
  then "N selected"), a Popover holding a Command list with checkboxes and
  counts, and a ghost Reset.
- **Geist Table and Calendar** (vercel.com/geist): an em dash for unknown
  values, presets beside a two-month calendar (last 3, 7, 14 days, last
  month).
- **Vercel Deployments and Logs** (docs): Deployments filters by Branch,
  Date range, Environment and Status dropdowns over the list; Logs opens a
  row in a right panel with a shareable URL.
- **Audit logs**: time, actor, action, target and IP are the common
  columns (Vercel, GitHub, Tailscale, Cloudflare); Tailscale shows readable
  labels with the diff in the detail; Vercel's export keeps the dotted
  code and previous and next values.

Options considered for density: one height (Geist) is simpler but either
crams lists people scan or wastes space in logs; three (Primer) is more
than ferricheck needs. **Chosen: two.** 44px for lists people scan and act
on (checks, incidents, settings lists), Primer spacious and Radix size 2;
36px for logs and histories read in bulk (audit, runs, assertions), Primer
normal and Radix size 1. Header 36px on `sunken`.

Options considered for filters: a facet sidebar with a query language
(Vercel Logs, GitHub audit) suits a log product with dozens of fields;
Linear's operator chips (is, is not, any of) are more than ferricheck's
filters, which are all "any of". **Chosen: the shadcn tasks pattern with
Vercel Deployments' set of dimensions:** a status segment where status is
the main question (it shows the counts), search, then one dashed chip per
facet that fills with its values, a single date-range chip with presets
and a two-month calendar, Clear once anything is set, and every value in
the URL. It is one row at 1280px because chips are as wide as their label.

Where a table sits: on the page, directly under the filter bar, when it is
what the page is about (lists, the audit log), as Primer's DataTable
guidance and Vercel Deployments do; inside a SettingsCard only when it is
one of several sections of a settings page, and then the card's title
names the set rather than repeating the page.

Detail: a 520px sheet from the end edge (dashboard-01, Vercel Logs),
addressed in the URL, with previous and next.

### The create flow with a test before saving

- **Grafana Synthetic Monitoring**: "Choose a check type" first (four
  types), then one form per type in five clickable steps, Test beside the
  form, Save from any step.
- **Datadog API tests** (docs.datadoghq.com/synthetics/api_tests): the
  type first, then one scrolling page of sections; Send shows the
  response "on the right side of your screen" and offers assertions from
  it.
- **Checkly** (checklyhq.com/docs): browser checks are written in an
  editor that is its own surface, with Run before Create.
- **Vercel new project**: one centred column, advanced settings collapsed.

Options considered:

1. The second pass: a form column and a permanent Test column at `xl`. The
   column was empty until a test ran, and a third of the page went unused.
2. Steps (Grafana): good for five equal steps, but a check's sections are
   unequal (Details is three fields, Request can be most of the work) and
   people edit any of them in any order.
3. Kind first, one scrolling form with a section index, results docked
   beside it when a test runs (Datadog's layout, Grafana's kind step).
   **Chosen.** The kind decides every field after it, so it is a step of
   its own, a grid of three families of three (no orphan). The form is one
   column 720px wide with a sticky index of its sections. Run test sits in
   the sticky ActionBar with Create; running opens the results as a column
   beside the form (400px at `xl`, 460px at `2xl`) that closes again, and
   below `xl` they stack under the form. A browser check's form takes the
   page width, because its script editor needs it, as Checkly gives code
   its own surface.

## 13. Detail pages and routed tabs (2026-10-29)

The owner named the defect: detail pages divided vertically into a long
run of sections, so a check's locations, definition, tests, history and
runs sat a scroll below its numbers. This pass read primary sources for
the routing and accessibility decisions and the installed router's source;
the product observations come from the public products as remembered and
from their docs, not from a logged-in session this pass, and are marked
"unverified" where a detail matters.

### What strong products do

- **GitHub repository.** The repository name and actions sit above an
  UnderlineNav of Code, Issues, Pull requests, Actions, Projects, Security,
  Insights and Settings, each its own URL (`/issues`, `/pulls`); counts are
  pills after the label; Code is the bare repository URL, not a redirect;
  narrow widths move the overflow into a menu. **Pull request**: title,
  state badge and meta above Conversation, Commits, Checks and Files
  changed, each a URL (`/pull/1/files`), Conversation at the bare URL, a
  sidebar beside the conversation. **Actions run**: a summary (status,
  duration, artifacts) over the jobs. The tab bar sticks under the header
  as the page scrolls (unverified for the run page).
- **Primer UnderlineNav** (primer.style, read this pass): for "2 or more
  related views" reached by links; a `counter` per item, loaded together to
  avoid layout shift; either every item has an icon or none does. Primer
  keeps a separate component, UnderlinePanels, for panels without links,
  which is the distinction between navigation and tabs this system draws.
- **Vercel.** A project's sections (Deployments, Analytics, Logs,
  Settings) moved from a tab row into the sidebar in February 2026
  (section 10), which suits sections of a whole project; one deployment's
  page still opens with a summary (preview, status, domains, source) and
  puts its build logs, runtime logs and resources in views below it
  (unverified: their exact names and whether each is a route).
- **Linear.** An issue has no tabs: description and activity in the main
  column, properties in a right sidebar. A project has routed views
  (Overview, Issues, Updates). One story keeps one column; several kinds
  of thing get tabs.
- **Datadog and Checkly** (docs screenshots, as section 3 notes): a
  synthetic test opens with its status, uptime and response-time charts
  and a time picker, then the run history with filters; a run result puts
  its details in tabs. Numbers and charts first is the shared shape.
- **Grafana.** An alert rule's detail page puts Query and conditions,
  Instances, History and Details in tabs under a header with the rule's
  state (unverified for the current version).
- **Stripe** object pages are the counterexample: a payment or customer
  stacks its sections (timeline, details, events) in a long column beside
  a details rail, readable because each section is short. Ferricheck's
  sections are not short: run histories, test lists and settings grow.

Consensus: identity, status and actions first; then the numbers and
charts that answer "is it healthy"; then routed tabs, the first at the
object's own URL; counts as pills; a sidebar only for metadata.

### Above the tabs versus inside them

Above: what a person checks on every visit and what explains the current
state. That is the header, the one condition that needs attention, and the
summary numbers and charts with the time range that scopes them. Inside:
anything that grows with use or is consulted on purpose (lists of runs,
tests, runners, connections, traffic; definitions and history; settings).
A test for a borderline block: if it is the reason someone opened the page
right now, it is above; if they go looking for it, it is a tab.

### Why tabs are routes

A query parameter (`?tab=locations`) would also give a URL, but a child
route gives each tab what a page has: its own loader and pending state, its
own search params with their own validation, code splitting, a
`notFound()` of its own, and the server rendering the right tab on reload.
The layout route keeps the header and summary mounted across tab changes,
which a component switching on a param can do too, but only routes get the
router's history, preloading on hover, active-link state and scroll
restoration for free. GitHub's tabs are paths, and Primer builds its
UnderlineNav from links.

### How each requirement is met

- **Child routes, index as default, no redirect.** File routes under the
  detail route (`checks/$checkId/_detail/index.tsx`, `locations.tsx`, ...).
  The bare URL is the default tab, as on a GitHub repository or pull
  request; a redirect would add a history entry and a round trip and make
  the shortest URL not the canonical one. Where the object has other pages
  (Edit, Visual review, a runner), the tabs sit under a pathless `_detail`
  layout so those pages do not inherit the header.
- **Header and summary not refetched or remounted.** TanStack Router keeps
  a parent match mounted when only a child changes. Its loader can still
  run again on every navigation (the default loader stale time is 0), so
  layout loaders read through `ensureQueryData`, which answers from the
  query cache, never `prefetchQuery`, which refetches past the query's
  stale time. The e2e spec counts requests to the check and its stats
  during tab switches (zero) and marks the H1 to prove it survives.
- **Own loader and pending state.** Each tab route has a loader or a query
  and `pendingComponent: PanelSkeleton`; the router's 200ms delay and
  300ms minimum (router.tsx) apply inside the panel.
- **Unknown tab.** With the default `notFoundMode: 'fuzzy'`, an unmatched
  path renders the not-found component of the nearest matched route,
  which for `/checks/x/bogus` is the check route itself, without the
  header. A `$` splat under the layout throws `notFound()` instead, so an
  unknown tab and a tab that does not apply (Tests on an HTTP check, whose
  loader throws) both render the app's NotFound inside the panel under
  the object's header, and answer 404.
- **Back, forward, reload, deep links.** Plain router navigation; each
  tab change pushes an entry; a filter inside a tab keeps the history
  behaviour it had before (the Runs filter replaces its entry).
- **Real links.** `<Link>` renders an anchor with an href, so cmd-click
  and middle-click open a browser tab; the router ignores modified clicks.
- **Active state from the router.** `Link` sets `aria-current="page"` and
  `data-status="active"` itself when the location matches
  (`resolveIsActive` in `@tanstack/react-router` 1.170.44, `link.tsx`);
  the bar passes `activeOptions={{ exact: true, includeSearch: false }}`
  so a filtered tab is still active, and styles off `data-status`. The
  server render computes the same state, so it hydrates without a flash.
- **A tab's filters survive switching away and back.** Options read:
  `retainSearchParams` (router-core `searchMiddleware.ts`) copies keys
  from the current URL into the next one, so it either drops the Runs
  filter the moment the person opens Locations, or, declared on the
  parent, writes `?runs=failures` onto every other tab's URL. Session
  storage survives a reload but the server cannot read it, so the hrefs
  would differ between the server render and hydration. Chosen:
  `DetailTabs` keeps an in-memory map from each tab's path to the search
  it last had and builds every tab link from it, so the Runs link reads
  `?runs=failures` after a visit to Locations. Both renders start with an
  empty map, the URL stays the record of what is shown, and back and
  forward replay real history entries. Params that belong to the summary
  (`window`, a run's `step` and `t`) are passed as `shared` and copied
  onto every link; `stripSearchParams` drops them at their defaults.
- **Scroll.** Tab links pass `resetScroll={false}`. The bar's click
  handler compares the scroll position with the point where the bar
  sticks: above it nothing moves; past it the page moves back to exactly
  that point, so the bar stays stuck and the new panel starts at its top.
  The panel's minimum height of one viewport keeps that point reachable
  when the new panel is short. Back and forward use the router's scroll
  restoration, keyed per history entry.
- **Breadcrumb names the page, not the tab.** A tab is a view of the
  object, not a level below it, and the bar already shows which view is
  open; a crumb per tab would also break the rule that the last crumb
  equals the H1. The window title carries the tab instead.
- **Old deep links.** Run alerts link to `/runs/$runId?step=`, still the
  default tab. Test history linked to `/runs/$runId?test=`, the old shape
  of a test's sheet; the run's index route now redirects that one shape
  to `/runs/$runId/tests?test=`, and the link points there directly.
  Check `?window=` and `?runs=`, suite `?filter=` and `?test=`, and
  location and visual review URLs keep their shapes.
- **Navigation, not a tablist.** The WAI-ARIA APG tabs pattern (read this
  pass) describes panels switched in place: focus moves between tabs with
  the arrow keys, the active tab carries `aria-selected` and the panel is
  associated with it. Links that load a new URL are navigation; the ARIA
  `aria-current="page"` value is defined for the current item in a set of
  navigation links. So the bar is a `nav` with a label naming the object's
  kind, links in normal tab order, and the current one marked, as
  Primer's UnderlineNav does.
- **Sticky, overflow, counts, hidden tabs.** The bar sticks at `top-14`
  under the 56px top bar; DataTable headers in the panel stick under it
  through a `--sticky-top` variable the panel sets. Narrow widths scroll
  the bar sideways with the active tab kept in view; counts are pills as
  GitHub and Primer show them; a tab that does not apply is left out, so
  nothing on the bar is disabled.
- **Unsaved edits.** Leaving a tab unmounts its panel. Settings cards
  already register with the shell's LeaveGuard; the status page's
  components list mounts its own.

## 14. First run and documentation sites (2026-11-06)

Read for `onboarding.md`: each product's own docs, changelogs and, for
Sentry, its open source (getsentry/sentry). Live UI was driven with
ferridriver; `llms.txt` was fetched with curl. Where nothing official
exists the finding says so.

### First run

- **Checkly** leads with the terminal: `npx checkly init`, `login` (in the
  browser), `test`, `deploy`
  (https://www.checklyhq.com/docs/cli, https://www.checklyhq.com/docs/quickstart.md).
  `init` offers an agent path that installs skills and copies a starter
  prompt for the project, or writes demo checks that run as written
  (https://www.checklyhq.com/changelog/whats-new-in-april-2026/). The web
  flow is Create a check, a template, Run check, Create
  (https://www.checklyhq.com/docs/quickstarts/browser-check.md). No
  checklist is documented.
- **Better Stack**: "URL to monitor" is the only required field; alerting
  defaults to the primary responder
  (https://betterstack.com/docs/uptime/monitoring-start.md). Nothing
  official on checklists or empty states.
- **Sentry**: the wizard is welcome, connect a repository, create a
  project, install the SDK, each with Skip setup
  (`static/app/views/onboarding/onboarding.tsx`,
  `onboardingSkipButton.tsx`). The checklist is a nav entry with a progress
  ring and eleven tasks, two of them not skippable
  (`views/navigation/primary/onboarding.tsx`,
  `components/onboardingWizard/taskConfig.tsx`). Progress is derived on the
  server and polled every second while open
  (`onboardingWizard/useOnboardingTasks.tsx`); it hides itself when every
  task is done, with no dismiss. The empty Issues page is a stepped
  install guide with the project's DSN filled in
  (`components/updatedEmptyState.tsx`). "Waiting for this project's first
  error" polls every 5 s and flips to "Take me to my error"
  (`utils/useEventWaiter.tsx`, `onboarding/components/firstEventFooter.tsx`).
  A forum report of the page stuck waiting
  (https://forum.sentry.io/t/unable-to-get-past-setup-sentry-step/12452)
  is why every wait needs a way out. Its agent setup copies a prompt with
  the real organization slug and shows the agent's run as it progresses
  (`onboarding/components/welcomeAgentSetup.tsx`).
- **Vercel** starts at a project from Git or a template
  (https://vercel.com/docs/accounts); its getting-started page now opens
  with a copyable agent prompt (https://vercel.com/docs/getting-started-with-vercel).
  Since 2024 an invitation leads to a sign-up made for the team, with the
  address already known and no personal team or trial to create
  (https://vercel.com/changelog/improved-team-onboarding-experience).
- **Linear**: invitations by email, a resettable link, or approved email
  domains (https://linear.app/docs/invite-members). Its checklist is
  known only from third-party walkthroughs
  (https://supademo.com/user-flow-examples/linear,
  https://speakerdeck.com/fmerian/linear-user-onboarding-magic-feeling-in-7-steps),
  the second calling a step "could be cut".
- **Stripe** lands in a sandbox with test keys on the home page
  (https://docs.stripe.com/get-started/account/set-up); docs samples carry
  the signed-in reader's test key (https://docs.stripe.com/keys);
  `stripe sandbox create` gives an agent working keys with no account
  (https://docs.stripe.com/sandboxes).
- **Datadog** runs an API test before saving and writes assertions from
  the response (https://docs.datadoghq.com/getting_started/synthetics/api_test/).

What we take: progress derived on the server (Sentry), pushed rather than
polled; the empty project as the waiting screen, with real values and a
way out; three ways in (browser, code, agent) with a prompt carrying the
project's real slugs (Sentry, Checkly, Vercel); `init` writing something
that runs as written (Checkly); invitees joining with their address known
(Vercel). What we leave: a nav entry with a ring (our sidebar keeps its
shape), stored ticks, tours, and keys in pages.

### Documentation sites

- **Vercel**: `/docs/<section>/<page>`, about 40 sidebar groups, CLI and
  REST API as sections. The home has tabbed quickstarts and an agent
  prompt; each page has Copy page and View as AI agent; ⌘K search is
  backed by Upstash. A page per CLI command (usage, then a heading per
  flag) with global options on one page, and a page per API operation
  with no try-it. Always latest; deep links go through `vercel.com/d?to=`
  (https://vercel.com/docs,
  https://vercel.com/docs/cli/deploy,
  https://vercel.com/docs/rest-api/projects/find-a-project-by-id-or-name,
  https://vercel.com/docs/project-configuration/project-settings). Its MCP
  page has a section per client with one-click Cursor and VS Code links
  (https://vercel.com/docs/agent-resources/vercel-mcp).
- **Stripe**: flat URLs, breadcrumbs, an agent quickstart first, and
  "Copy for LLM" and "View as Markdown" per page; `/` opens a custom
  search modal. The API reference scrolls a resource page in three
  columns with a URL per method; the CLI is one long page with a URL per
  command. It has an API version selector, and samples show the reader's
  test key when signed in (https://docs.stripe.com/, https://docs.stripe.com/api/customers/create,
  https://docs.stripe.com/cli/listen, https://docs.stripe.com/mcp).
  Its docs run on Markdoc, which Stripe built and published.
- **Checkly** (Mintlify): tabs for Docs, Constructs, CLI Reference, API
  Reference, Guides; a page per CLI command (usage, options, examples,
  related); a page per API operation generated from the spec with a try-it
  panel and responses per status; ⌘K search and ⌘I assistant; no reader
  values (https://www.checklyhq.com/docs/cli/checkly-test,
  https://www.checklyhq.com/docs/api-reference/checks/list-all-checks,
  https://www.checklyhq.com/docs/ai/mcp-server).
- **Better Stack**: an API section per product, a page per operation with
  named curl examples, Algolia DocSearch, no "On this page", no
  `llms.txt` (https://betterstack.com/docs/,
  https://betterstack.com/docs/uptime/api/list-all-existing-monitors/).
- **Sentry**: a page per API operation with a Scopes section; samples
  whose organization, project and DSN are dropdowns once signed in;
  `orgredirect` links into the product; Algolia search
  (https://docs.sentry.io/api/events/list-a-projects-issues/,
  https://docs.sentry.io/platforms/javascript/guides/nextjs/,
  https://docs.sentry.io/api/).
- **Linear**: product docs at `/docs/<slug>` in 11 groups, developer docs
  apart; the home addresses agents first; a command-menu search; no
  generated API reference (https://linear.app/docs,
  https://linear.app/developers/graphql, https://linear.app/docs/mcp).
- **`llms.txt`** answers 200 at Vercel, Stripe, Linear, Checkly and
  Sentry and 404 at Better Stack; Checkly's `llms-full.txt` is 3.3 MB.

What we take: a page per CLI command and per API operation, the scope on
each operation (Sentry), Markdown twins and `llms.txt`, an agent-first
landing, deep links that fill in the organization and project (Vercel,
Sentry), the reader's organization and project in samples (Sentry) but
never their keys, Markdoc (Stripe). What we leave: hosted search (it
cannot serve a self-hosted install), try-it panels, a sidebar of forty
groups, and one long CLI page.

## Screenshots

Third-party screenshots are not committed. The captures listed below were taken
with ferridriver during the research session and can be retaken from the URLs
named in each section.

- `betterstack-status.png`: status.betterstack.com, 90-bar uptime card, status pills.
- `betterstack-status-incidents.png`: Better Stack previous-incidents timeline (full page).
- `betterstack-status-tooltip.png`: uptime bar hover tooltip.
- `betterstack-uptime.png`: Better Stack Uptime marketing page with a small app screenshot.
- `checkly-status-page.png`: is.checkly.online, 90-bar rows with partial-degraded days.
- `checkly-dashboard.png`: Checkly public dashboard from docs, per-run bars and P95/P99.
- `checkly-browser-check-overview.png`: Checkly browser check editor header from docs.
- `checkly-home.png`: checklyhq.com marketing hero.
- `datadog-test-runs-explorer.png`: Datadog Synthetics results explorer table from docs.
- `datadog-api-test-run.png`: Datadog API run detail with timing waterfall from docs.
- `geist-typography.png`, `geist-colors.png`, `geist-button.png`, `geist-input.png`, `geist-table.png`, `geist-badge.png`, `geist-status-dot.png`, `geist-empty-state.png` (full page with best practices), `geist-materials.png`, `geist-skeleton.png`, `geist-grid.png`, `geist-icons.png`: Geist docs pages.
- `githubstatus.png`, `githubstatus-tooltip.png`, `githubstatus-history.png`: Atlassian Statuspage reference.
- `grafana-play-home.png`, `grafana-play-alerting.png`, `grafana-play-timeseries.png`: Grafana shell, alert rules list, time-series panel.
- `linear-home.png`: linear.app with the embedded app mock (dark surfaces, nav density).
- `linear-changelog.png`: Linear changelog typography.
- `linear-status.png`, `linear-status-tooltip.png`: incident.io status page for Linear.
- `posthog-trends-dark.png`: PostHog trends chart and date presets from docs.
- `sentry-issues-list.png`, `sentry-issue-detail.png`: Sentry docs screenshots.
- `sentry-status.png`, `supabase-status.png`, `vercel-status.png`, `vercel-status-dark.png`: further status pages.
- `vercel-observability.png`: Vercel Observability chart and table from docs.

