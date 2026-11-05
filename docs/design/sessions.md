# Browser sessions

How ferricheck models a browser kept on a runner for someone elsewhere to
drive, what each screen shows, and how recordings and AI drafts became
sessions. `DESIGN.md` holds the components and the status vocabulary;
`ARCHITECTURE.md` (Browser sessions) holds admission, the runner's side,
the streams between replicas and the limits. This document is the product
design the two serve, written to read like `locations.md` and `tunnels.md`
wherever they meet.

## The model

- **Session.** A Chromium on one of the project's locations, opened now or
  not at all, for a person, a CI suite or an agent. Its kind says how a
  client reaches it: the live view only (`ferridriver`), a DevTools
  endpoint (`cdp`) or ferridriver's MCP server (`mcp`). Every kind has the
  live view. It ends when someone ends it, when it goes unused for its idle
  timeout, at its time limit, or when its runner goes.
- **Recording.** A session with the recorder on. What its driver does
  becomes the steps of a browser check, shown on its Steps tab and kept as
  its spec once it ends. There is no separate resource: `recorder=true` on
  the list finds them.
- **Draft.** An AI draft explores its start page in a session it opens
  itself, so a person watches the page the model reads while it reads it,
  and the replay is there afterwards. The draft records its session id.
- **Driver.** The one person in control. Input from anyone else is refused
  on the server. CDP and MCP clients are not arbitrated: they are the
  session's purpose, and the live view shows what they do.
- **Replay.** What the session showed and logged, kept with its row:
  frames on the session's own clock, the pages each target opened and
  where it navigated, the console and the network without bodies.
  Secrets and header values the session was given are redacted as a
  check's are.
- **Labels.** `key=value` pairs a client sets at open (`ci_run=1234`), up to
  16. The list filters by them and `POST .../sessions/end` ends every open
  session of the caller's that carries them.

Words: the UI says session, live view, replay, control, watching,
recording and steps. "Connect" is always a client's DevTools or MCP
connection; a person watching is a viewer.

## Status

Computed on the server from the row and used by every screen, the CLI and
the MCP tools:

- `queued`: waiting for a runner, at most 30 seconds.
- `starting`: a runner took it and is starting the browser.
- `live`: the browser is up.
- `ended`: it ended, with a reason (`stopped` and who by, `idle`,
  `time_limit`).
- `cancelled`: ended before it started, or a recording discarded.
- `no_runner`: no runner at the location took it in time.
- `failed`: the browser could not start, or its runner went
  (`runner_lost`).

The list's status segment groups them as Live (`queued`, `starting`,
`live`), Ended (`ended`, `cancelled`) and Failed (`failed`, `no_runner`),
with a count each under the list's other filters.

## What a reader may do

The session carries `can`, the actions the reader may take now, as every
redesigned resource does:

- `drive`, `end`: whoever started it (the person, their agent or the same
  API key) or a project admin, while it is open. Anyone else in the
  project watches.
- `take_over`: a project admin taking control from someone else. The
  timeline records who it was taken from.
- `connect`: `drive` on a `cdp` or `mcp` session. A connect URL lasts an
  hour at most and never past the latest the session can run to.
- `save_state`: while it is live, for whoever started it or holds control,
  when they may edit the project's values.

Control is a person's alone: taking it needs a live view open, and it is
let go 30 seconds after its holder's last live view closes, so a closed
tab does not keep a session from its next driver.

## Replay, and the frame measurement

A replay is kept by default. A session opened with `record: false`, or in
an organization whose data controls turn off "Keep replays of browser
sessions", keeps none. The runner writes it while the session runs: a
frame of the page the live view watches at most every 500 ms, plus one
after any input, and from a DevTools connection of its own the page
timeline, console and network of every target. The frames go up in
numbered stored zips (`replay-0000.zip`, one JPEG per entry) as each fills
or a checkpoint closes it, and every 30 seconds the rest goes up as one
gzipped JSON document (`evidence.json.gz`) naming only frames already up,
through the job's artifact routes, under the session's own storage prefix.
They are deleted with the row. While someone watches, the screencast and
so the replay's frames are the size the largest viewer shows; unwatched,
the page's CSS size. A session whose runner went keeps the replay as its
last checkpoint left it, up to 30 seconds short of the end, and says so.

Measured on the runner's screencast (JPEG quality 70, 1280 by 720, a frame
at most every 500 ms and one after input):

- An idle article page for 60.7 s: 3 frames, 214 KB, 71 KB a frame.
- Scrolling continuously for 61.3 s: 119 frames, 10.1 MB, 85 KB a frame,
  about 9.9 MB a minute.
- Typing a key every 800 ms for 50.6 s: 78 frames, 2.79 MB, 36 KB a frame,
  about 3.3 MB a minute.

The screencast only sends a frame when the page changes, so an idle
session costs almost nothing, and the worst case is a page that changes
continuously. The plan's `maxVideoMb` caps a replay's frames (50 MB on
Free, 200 on Team, 500 on Enterprise), which at the worst case is about
5, 20 and 50 minutes of continuous change. 500 ms stays: halving it
doubles the worst case for motion a reviewer does not need to see, and the
frame after input already catches what a click did. Frames past the cap
are dropped and the replay says it was truncated; the page timeline,
console and network carry on to the end.

## Recordings

"Record a journey", from New check, the project's overview or the list,
opens New session with the Recording preset. The session's page is the
recording: the person who started it is given control as it comes up, the
recorder's controls and its steps sit under the live view, and the header
carries Stop recording. Once it ends its Steps tab holds the spec and Use
as check opens New check from it.

A value typed into a secret field (a password, or a field whose
`autocomplete` names a credential, a one-time code or a card) never
becomes a literal: the step reads `process.env.NAME`, `NAME` the field's
label in upper snake case, and the value reaches only the runner, which
redacts it from the replay and hands it over in its finish report. It is
kept sealed with the recording and shown to nobody. A fill the recorder
took for plain text is made a secret with Treat as secret, while
recording or after; after, the stored spec is rewritten and the value it
held sealed. The recordings API, its socket and the
`/recordings` pages are gone with no alias.

## Drafts

A draft opens a session at its location, with its start URL, its name
`AI draft: <host>` and a two-minute limit, inside the transaction that
creates the draft. The runner reads the page's title, URL and
accessibility snapshot once it loaded, ends the session, and the model
writes from it. Retrying a draft opens a new session. The draft page has a
Browser section: the live view while it explores, its replay after, and
Open session. A draft whose session never reported is failed by the
scheduler rather than left exploring. The `explore` job kind is removed:
the engine has one way to open a browser for someone, and drafts are
Chromium only, as sessions are.

## Screens

- **List.** Status segment, Kind and Location facets, label chips and
  Started by me, all in the URL. Each row: status with the reason it
  ended, the session's name (else its host, else its kind), a badge for a
  recording or a draft, how a client connects, who started it, location,
  duration and when. The footer shows the CLI command CI opens one with.
- **New session.** A `FormDialog`: Connect with (Live view, Recording, CDP,
  MCP), Location, Starting URL, a tunnel and a storage state to start
  signed in from when the project has any, and under More options the time
  limit and device. It lands on the session; a CDP or MCP session lands on
  its Connect tab with the URL minted at open.
- **Detail.** The page header carries status, kind, location, time left,
  who is connected and who is in control, with the actions `can` allows:
  Take control, Release control or Take over; Stop recording for a
  recording; and in the overflow Extend by, Save sign-in as browser file,
  Copy ID, and End session or Discard recording. One condition alert
  above the tabs says the one thing that needs a look: an agent asking for
  a person (with Done and Give up), ends soon (Keep alive when idle,
  Extend at the time limit), waiting for or starting a runner, no runner,
  failed, or ended and why. The rail holds the details and the timeline.
- **Tabs**, each its own route: Live while it is open, Replay once it
  ended (the run detail's frame player, pages as its segments and console
  errors marked on the ruler); Console and Network once it ended (the run
  detail's components); Steps for a recording; Connect for an open CDP or
  MCP session, with Playwright, Puppeteer and ferridriver snippets or an
  MCP client's configuration.
- **Live tab.** The browser's tabs by title when it has more than one, the
  one shown selected and the others for the person in control to show;
  the page drawn to fit the column, frames sent at that size; a dropdown
  pressed on opens as a list over it, one inside a frame too.
- **Steps tab.** While recording, the steps as they come, with Treat as
  secret on each fill for the person in control. Once ended: "Kept out of
  the spec", each secret's name and where it was typed ("from the field
  'Password' on shop.example.com"), the fills still typed in clear with
  Treat as secret for whoever recorded it or an admin, and the spec.
- **Use as check** from a recording that kept secrets adds a Recorded
  secrets section to New check: per secret, save the recorded value as a
  project secret (in every environment or one), read one of the project's
  secrets instead (the script is renamed), or type a value. Each is done
  as the check is created, and the recording lets go of its copy.

## API

Under `/api/v1/orgs/{org}/projects/{project}`:

- `GET sessions` with `status`, `kind`, `recorder`, `location`,
  `startedBy` (`me` or an id) and `label`, newest first, with `counts`.
- `POST sessions` with `Idempotency-Key`, `labels`, `record`,
  `browserFile`; `429` with `Retry-After` when no runner has a browser
  free, which `ferricheck session open` waits through until `--timeout`.
- `GET sessions/{id}`, `POST .../end` (`discard` for a recording),
  `POST sessions/end` by labels, `POST .../keepalive`, `POST .../extend`.
- `POST|DELETE .../control`, `POST .../connect`, `POST .../state`.
- `POST .../human`, `GET .../human/{request}`,
  `POST .../human/{request}/answer`.
- `GET .../replay`, `.../replay/frames/{n}`, `.../console`, `.../network`,
  `.../timeline`.

MCP adds `get_session`, `connect_session`, `extend_session` and
`request_human`, which waits for Done or Give up. Webhook channels can
subscribe to `session.started` and `session.ended`, sent through the
egress client like every other event.

## Runner and protocol

Every kind runs on `ferridriver browser serve`. A `cdp` session hands its
endpoint to clients, an `mcp` session adds `ferridriver mcp --connect`, and
a recording adds a ferridriver session host connected to the same browser
for its recorder. One runner path serves all of them, so the replay, the
storage state and the live view are the same everywhere. Each process
started outside a sandbox reads a pipe the runner holds and runs with
ferridriver's `--exit-with-stdin`, so a runner killed outright takes its
browsers with it. The runner protocol is 5; the control plane refuses any older runner
every job, with a message naming the protocol it needs.

## Decisions

- **`can` is a list of actions**, not an object of booleans: it is how
  tunnels, locations and projects carry it, and it adds `take_over` and
  `save_state` without changing a shape.
- **Control is for people only.** An API key or an agent drives through
  CDP or MCP, which are not arbitrated; giving them control would let an
  agent lock a person out of a session it asked them to help with.
- **Control goes 30 seconds after its holder's last live view.** Without
  it a closed tab holds a session until an admin takes over.
- **Ending by label ends only the caller's sessions,** even for an admin:
  a label is the caller's own name for its work, and another CI job's
  `ci_run=1` is not theirs to end.
- **A recording's starter gets control as it comes up,** because a
  recording is driven by whoever records it.
- **The killed-runner test lives with the CLI's tests,** since it needs the
  real runner binary to kill.
- **A session's processes end with their input,** not with a watcher of
  the runner's: the system closes a pipe whatever ended its holder, on
  every platform, and ferridriver closes its browsers on the way out.
- **Replays of an idempotent open are replayed whole,** connect token
  included, because only the same principal with the same key gets the
  stored answer.
- **The shortest session is 10 seconds and its idle timeout must be under
  its limit,** so an idle timeout never silently becomes the limit.
- **The live view follows the tab in use,** the one opened, navigated or
  given input last by anyone, since headless Chromium says nothing when a
  client brings a tab forward; the tab strip lets the person in control
  show another, for everyone watching, as a shared screen would.
- **Frames are as large as the largest viewer shows them,** and none go up
  while nobody watches. The replay takes the same frames, so it is as
  sharp as what was watched; a floor for it would have kept every desktop
  session at full size.
- **A dropdown opens in the viewer,** over the select, because the browser
  draws its list where no screencast sees it; the choice is made as the
  browser's own list makes it.
- **A device is the session's own pages',** its pixel ratio, mobile layout
  and touch screen, while a client's own contexts keep the emulation they
  ask for. Its browser draws at the device's scale, the only way Chromium
  screencasts device pixels under emulation (the override's scale factor
  and `Emulation`'s `scale` both leave frames at CSS size), so a phone is
  sharp on a HiDPI viewer; a client's context with no emulation of its
  own gets that scale too.
- **A replay goes up as it is recorded,** in segments and a checkpoint
  every 30 seconds, so a runner that dies loses at most the last half
  minute rather than the whole session; a shorter interval costs an upload
  of the log each time for little more kept.
- **A recording's secrets are named by their field,** in upper snake
  case, and the same value typed again reuses the name, so the spec reads
  like what the person did; Use as check lets each be saved, mapped to a
  project secret or typed, because the recorded value is often a test
  account's real password that belongs in a secret anyway.
- **The header counts down the time limit,** not the idle deadline, which
  moves with every use; the condition alert warns of going idle once it is
  three minutes away.

## What others do, and what we took

Browserbase, Steel and Hyperbrowser record every session by default
(Browserbase keeps it 30 days, `recordSession: false` turns it off); we
keep a replay by default too, as long as the row, and cap it by the plan's
video size rather than a separate quota. Their live views are a URL that
whoever holds it can watch and often drive, interactive or view-only per
URL. Ours sits behind sign-in: anyone in the project watches, one person
drives, and an admin can take over, so a session an agent asks a person
into is not fought over. Steel cannot change a live session's timeout; we
offer Extend within the plan's longest session. Browserbase's metadata
query and Steel's `releaseAll` are the model for finding and ending by
label. Browserless queues requests past its concurrency limit; we keep the
`429` with `Retry-After`, since a session is wanted now or not at all, and
the CLI waits through it.
