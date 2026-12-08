//! Deserializable parameter structs for every MCP tool.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::schema::api_schema;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListRuns {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Only this check's runs, by id.
  pub check_id: Option<String>,
  /// `passed`, `degraded`, `failed`, `error`, or `failures` for the last two.
  pub status: Option<String>,
  /// Only runs that passed on a retry after a failed attempt.
  pub flaky: Option<bool>,
  /// Only runs from this location, by id from `list_locations`.
  pub location_id: Option<String>,
  /// How many, newest first; 50 when left out, at most 200.
  pub limit: Option<u32>,
  /// The `nextCursor` an earlier page answered, for the runs before it.
  pub before: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CheckHistory {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The check, by id.
  pub check_id: String,
  /// Only runs from this location, by id from `list_locations`.
  pub location_id: Option<String>,
  /// How many hours, newest first; 50 when left out, at most 200.
  pub limit: Option<u32>,
  /// The `nextCursor` an earlier page answered, for the hours before it;
  /// when left out, the hours from where every run is no longer kept.
  pub before: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListChecks {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `passing`, `degraded`, `failing`, `pending` or `paused`.
  pub status: Option<String>,
  /// Matches check names and tags.
  pub q: Option<String>,
  /// How many, worst first; 50 when left out, at most 200.
  pub limit: Option<u32>,
  /// The `nextCursor` an earlier page answered, for the checks after it.
  pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Id {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetRunNetwork {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The run's id.
  pub id: String,
  /// Only requests that failed (status >= 400 or status 0, excluding unprompted 404 `/favicon.ico`).
  #[serde(default)]
  pub failed_only: bool,
  /// Maximum number of network entries to return (default 30, at most 200).
  pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetRunScreenshot {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The run's id.
  pub id: String,
  /// Specific screenshot artifact name from `get_run`; omitted to automatically pick the run's failure screenshot.
  pub name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ViewportInput {
  /// Viewport width in pixels (200 to 4000).
  pub width: u32,
  /// Viewport height in pixels (200 to 4000).
  pub height: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GeolocationInput {
  /// Latitude in degrees (-90 to 90).
  pub latitude: f64,
  /// Longitude in degrees (-180 to 180).
  pub longitude: f64,
  /// Optional accuracy in meters (0 to 1000000).
  pub accuracy: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetSessionEvidence {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The session's id (live or ended).
  pub id: String,
  /// Evidence to read: `console`, `network`, `timeline`, or `state` (live pages, emulation, and error counts).
  pub kind: String,
  /// For `console`: filter by level (`error`, `warning`, `log`, `info`, `debug`).
  pub level: Option<String>,
  /// For `network`: return only failed requests (status >= 400 or status 0).
  pub failed_only: Option<bool>,
  /// For `network`: case-insensitive URL substring filter.
  pub url_contains: Option<String>,
  /// Maximum number of entries to return (default 50, at most 200).
  pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct HeaderInput {
  /// HTTP header name (RFC 7230 token, e.g. `X-WAF-Bypass`).
  pub name: String,
  /// HTTP header value; may reference project variables or secrets as `{{NAME}}`.
  pub value: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ControlSession {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live session's id.
  pub id: String,
  /// Action: `navigate`, `go_back`, `go_forward`, `reload`, `new_tab`, `select_page`, `close_tab`, or `set_emulation`.
  pub action: String,
  /// Target http(s) URL for `navigate`, or optional URL for `new_tab`.
  pub url: Option<String>,
  /// Page id for `select_page` or `close_tab` (from `get_session_evidence` with `kind: "state"`).
  pub page: Option<String>,
  /// For `set_emulation`: device preset name (e.g. `iPhone 15`, `Pixel 7`).
  pub device: Option<String>,
  /// For `set_emulation`: viewport width and height in pixels (200 to 4000).
  pub viewport: Option<ViewportInput>,
  /// For `set_emulation`: preferred color scheme (`light` or `dark`).
  pub color_scheme: Option<String>,
  /// For `set_emulation`: BCP 47 locale (e.g. `en-GB`).
  pub locale: Option<String>,
  /// For `set_emulation`: IANA time zone (e.g. `Europe/Berlin`).
  pub timezone: Option<String>,
  /// For `set_emulation`: emulated geolocation.
  pub geolocation: Option<GeolocationInput>,
  /// For `set_emulation`: set true to clear previously emulated geolocation.
  pub clear_geolocation: Option<bool>,
  /// For `set_emulation`: custom User-Agent string.
  pub user_agent: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExportSession {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The recording session's id (live or ended).
  pub id: String,
  /// Target code format: `ferridriver` (default), `playwright`, `rust`, or `gherkin`.
  pub format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct InProject {
  /// The project, by slug, from `list_projects`.
  pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RunCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the check is not run twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateSession {
  /// `cdp` for a Chrome `DevTools` Protocol endpoint (Playwright's
  /// `connectOverCDP`, `ferridriver test --connect`, any CDP client), or
  /// `mcp` for ferridriver's MCP tools driving the browser.
  pub kind: String,
  /// `chromium` (the default), `firefox`, `webkit` or `lightpanda`. Only
  /// Chromium serves a `cdp` session, so the other engines take `kind` `mcp`.
  pub browser: Option<String>,
  /// Live-view display transport (`auto`, `wayland`, or `screencast`; default `auto`).
  pub display: Option<String>,
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Where the browser runs: a location id from `list_locations`.
  pub location_id: String,
  /// The page the browser opens on.
  pub url: Option<String>,
  /// What it is for, shown to people on the sessions page.
  pub name: Option<String>,
  /// How long it may go unused before it ends, in seconds.
  pub idle_seconds: Option<u32>,
  /// The most it may run, in seconds, up to the plan's limit.
  pub max_seconds: Option<u32>,
  /// How long to wait for a runner with room and for the browser to be
  /// ready (default 30 seconds).
  pub timeout_seconds: Option<u32>,
  /// One of the project's tunnels, from `list_tunnels`, for the browser
  /// to reach hosts on the tunnel's network, such as an app behind a
  /// firewall.
  pub tunnel_id: Option<String>,
  /// Your own key=value labels to find the session by later, such as
  /// `{"task": "checkout-research"}`.
  #[serde(default)]
  pub labels: std::collections::BTreeMap<String, String>,
  /// One of the project's storage states, from `list_browser_files`, for
  /// the browser to start signed in.
  pub browser_file: Option<String>,
  /// A browser profile, from `list_browser_profiles`, to start from and
  /// write back when the session ends, so your next session starts signed
  /// in as this one ended; made when the project has none of that name.
  /// One session writes a profile at a time.
  pub profile: Option<String>,
  /// Start from the profile and write nothing back, so it can be used
  /// while another session writes it.
  pub profile_read_only: Option<bool>,
  /// A proxy every connection of the browser leaves through,
  /// `http://host:port` or `socks5://host:port`.
  pub proxy: Option<String>,
  /// The name of the project's secret variable holding the proxy's
  /// `user:password`, from `list_variables`.
  pub proxy_credentials: Option<String>,
  /// Keep a replay of what the browser showed and logged (default true).
  pub record: Option<bool>,
  /// Run ferridriver's recorder to capture actions for `export_session` (only for `ferridriver` sessions with a `url`).
  pub recorder: Option<bool>,
  /// Device preset name (e.g. `iPhone 15`, `Pixel 7`).
  pub device: Option<String>,
  /// Custom viewport width and height in pixels (200 to 4000), overriding device.
  pub viewport: Option<ViewportInput>,
  /// Preferred color scheme (`light` or `dark`).
  pub color_scheme: Option<String>,
  /// BCP 47 locale (e.g. `en-GB`).
  pub locale: Option<String>,
  /// IANA time zone (e.g. `Europe/Berlin`).
  pub timezone: Option<String>,
  /// Emulated geolocation.
  pub geolocation: Option<GeolocationInput>,
  /// Extra HTTP headers added to every browser request (max 32, e.g. authorized WAF/firewall
  /// allowlist headers). Values may reference project variables or secrets as `{{NAME}}`.
  #[serde(default)]
  pub extra_headers: Option<Vec<HeaderInput>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateShareLink {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `run`, `suite_run`, `incident`, or `session` for an ended session's
  /// recording.
  pub kind: String,
  /// The run's, suite run's, incident's or session's id.
  pub object_id: String,
  /// Days the link opens, within the plan's longest (default 7).
  pub expires_in_days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProfileByName {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The profile's name, from `list_browser_profiles`.
  pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSessions {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `live` (waiting for a runner, starting or live), `ended` or `failed`;
  /// omit for all.
  pub status: Option<String>,
  /// Only sessions carrying this label, `key=value`.
  pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConnectSession {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The session's id.
  pub id: String,
  /// How long the URL lets a client connect, in seconds (30 to 3600);
  /// never past the session's own end.
  pub ttl_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExtendSession {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The session's id.
  pub id: String,
  /// Seconds to add to its time limit, within the plan's longest session.
  pub seconds: u32,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RequestHuman {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The session's id.
  pub id: String,
  /// What the person is to do, such as "Sign in with the code sent to the
  /// on-call phone, then press Done".
  pub instructions: Option<String>,
  /// A request made earlier that is still pending, to keep waiting for it
  /// rather than asking again.
  pub request_id: Option<String>,
  /// How long to wait for the answer (default 300 seconds, at most 900);
  /// still pending then, call again with `request_id`.
  pub timeout_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListOrgIncidents {
  /// Only these projects', by slug from `list_projects`; omit for every
  /// project the credentials reach.
  #[serde(default)]
  pub projects: Vec<String>,
  /// `open`, `acknowledged` or `resolved`; omit for all.
  pub status: Option<String>,
  /// Words in the title, the check's name or the cause, or a number such
  /// as INC-42.
  pub search: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateOverride {
  /// The schedule, by its name or id from `who_is_on_call`.
  pub schedule: String,
  /// Who goes on call: someone in the schedule's rotations, by name.
  pub member: String,
  /// RFC 3339.
  pub starts_at: String,
  /// RFC 3339; after `starts_at`.
  pub ends_at: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDeliveries {
  /// Only these projects' deliveries, by slug from `list_projects`; omit
  /// for every project the credentials reach and alerts about none.
  #[serde(default)]
  pub projects: Vec<String>,
  /// Any of `queued`, `retrying`, `delivered`, `failed`, `not_sent`; omit
  /// for all.
  #[serde(default)]
  pub status: Vec<String>,
  /// Only this channel's, by its id from `list_channels`.
  pub channel: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RouteFields {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// A channel's name or id to send to; give this or `policy`.
  pub channel: Option<String>,
  /// An escalation policy's name or id to start; give this or `channel`.
  pub policy: Option<String>,
  /// One of the project's checks; not beside `tags`.
  pub check_id: Option<String>,
  /// Only the project's checks carrying any of these. With neither this nor
  /// `check_id`, the route covers every check in the project.
  #[serde(default)]
  pub tags: Vec<String>,
  /// Only incidents of these severities (`critical`, `major`, `minor`);
  /// every one when omitted.
  pub severities: Option<Vec<String>>,
  /// `infrastructure` for alerts about the project's tunnels, sent to a
  /// channel; incidents when omitted.
  pub subject: Option<String>,
  /// Any of `opened`, `acknowledged`, `resolved`; `opened` and `resolved`
  /// when omitted.
  pub events: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateRoute {
  /// The route's id, from `list_alert_routes`.
  pub id: String,
  #[serde(flatten)]
  pub route: RouteFields,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WindowFields {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub name: String,
  /// RFC 3339; the first occurrence.
  pub starts_at: String,
  pub ends_at: String,
  /// The project's checks it covers. With neither these nor `tags`, the
  /// window covers every check in the project.
  #[serde(default)]
  pub check_ids: Vec<String>,
  #[serde(default)]
  pub tags: Vec<String>,
  /// `none`, `daily` or `weekly`.
  pub recurrence: Option<String>,
  /// IANA name the window repeats in; UTC when omitted.
  pub timezone: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateWindow {
  /// The window's id, from `list_maintenance_windows`.
  pub id: String,
  #[serde(flatten)]
  pub window: WindowFields,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListIncidents {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `open`, `acknowledged` or `resolved`; omit for all.
  pub status: Option<String>,
  /// Words in the title, the check's name or the cause, or a number such
  /// as INC-42.
  pub search: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OpenIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// What is wrong, in a line.
  pub title: String,
  /// The project's check it concerns, from `list_checks`; its failures
  /// then join this incident.
  pub check_id: Option<String>,
  /// `critical`, `major` or `minor`; the check's, or major, when omitted.
  pub severity: Option<String>,
  /// Who owns it: the user id of someone who reaches the project.
  pub assignee_id: Option<String>,
  /// What is known so far, the first entry on the timeline.
  pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  pub title: Option<String>,
  /// `critical`, `major` or `minor`.
  pub severity: Option<String>,
  /// Who owns it: the user id of someone who reaches the project.
  pub assignee_id: Option<String>,
  /// Leave it without an owner.
  #[serde(default)]
  pub unassign: bool,
  /// Attach it to this open incident (its id, from `list_incidents`, in
  /// any project): it stops paging and is told and written up as part of
  /// that one.
  pub parent_id: Option<String>,
  /// Detach it from the incident it is attached to.
  #[serde(default)]
  pub detach: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StatusPageRef {
  /// The page's address (`acme-status` for /status/acme-status) or id, from
  /// `list_status_pages`.
  pub page: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ComponentImpact {
  /// The component's name on the page, from `get_status_page`.
  pub component: String,
  /// `degraded`, `partial_outage` or `major_outage`.
  pub impact: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PublishIncident {
  /// The incident's project, by slug, from `list_projects`.
  pub project: String,
  /// The incident's id.
  pub id: String,
  /// The status page's address or id, from `list_status_pages`.
  pub page: String,
  /// What readers see as the report's title; the incident's when omitted.
  /// Write it for customers, not for the team.
  pub title: Option<String>,
  /// `investigating`, `identified`, `monitoring` or `resolved`.
  pub state: String,
  /// The first update, in plain words for customers.
  pub message: String,
  /// The components affected and how.
  #[serde(default)]
  pub components: Vec<ComponentImpact>,
  /// Tell the page's subscribers; true unless false.
  pub notify: Option<bool>,
  /// Save it unpublished, for a person to review and publish.
  #[serde(default)]
  pub draft: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PostStatusUpdate {
  /// The status page's address or id.
  pub page: String,
  /// The report's id, from `get_status_page` or an incident's `reports`.
  pub report: String,
  /// `investigating`, `identified`, `monitoring` or `resolved`.
  pub state: String,
  /// What readers should know now, in plain words for customers.
  pub message: String,
  /// The components affected now and how; omit to leave them as they are.
  pub components: Option<Vec<ComponentImpact>>,
  /// Tell the page's subscribers; true unless false.
  pub notify: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WritePostmortem {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The incident's id.
  pub id: String,
  /// The whole document, in Markdown: summary, impact, root cause,
  /// resolution, what went well, what we change.
  pub body: String,
  /// `draft`, `in_review` or `completed`.
  pub state: String,
  /// A short text for customers, published on the incident's status
  /// reports by a person in the app; omit to keep what is there.
  pub public_body: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListFollowUps {
  /// Only these projects', by slug from `list_projects`; omit for all.
  #[serde(default)]
  pub projects: Vec<String>,
  /// `open`, `done` or `wont_do`; omit for all.
  pub state: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddFollowUp {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The incident's id.
  pub id: String,
  /// What the team will change.
  pub title: String,
  /// The user id of someone who reaches the project.
  pub owner_id: Option<String>,
  /// When it is due, as YYYY-MM-DD.
  pub due_on: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CommentOnIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// The update, for the team only; never shown on a status page.
  pub body: String,
}

/// A JSON value passed to the API as it is, described by the API's schema.
macro_rules! api_value {
  ($name:ident = $schema:literal) => {
    #[derive(Debug, Deserialize)]
    #[serde(transparent)]
    pub struct $name(pub Value);

    impl JsonSchema for $name {
      fn inline_schema() -> bool {
        true
      }

      fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed($schema)
      }

      fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        api_schema(generator, $schema)
      }
    }
  };
}

api_value!(CheckInputValue = "CheckInput");
api_value!(DeployCheckValue = "DeployCheck");
api_value!(CheckConfigValue = "CheckConfig");

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// `locations` come from `list_locations` with this project.
  pub check: CheckInputValue,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the check is not created twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Deploy {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The environment the checks run in, by name. A deploy manages the
  /// project's checks in that environment only.
  pub environment: Option<String>,
  /// The project's variables to set, by name.
  #[serde(default)]
  pub variables: std::collections::BTreeMap<String, String>,
  /// The project's secrets read from a store, by name: where in which
  /// store, `{ "STRIPE_KEY": { "store": "vault-prod", "reference": "web/stripe#api_key" } }`.
  /// Never a secret's value.
  #[serde(default)]
  pub secrets: Map<String, Value>,
  /// Environments by name, each with the variables and secrets it sets
  /// over the project's: `{ "staging": { "variables": { "BASE_URL": "..." } } }`.
  #[serde(default)]
  pub environments: Map<String, Value>,
  /// Declared checks, each with a stable `key`.
  pub checks: Vec<DeployCheckValue>,
  /// Report the changes without making them.
  #[serde(default)]
  pub dry_run: bool,
  /// The token a deploy that deletes checks answers with. Pass it only
  /// once the user has approved the plan that came with it.
  pub confirmation: Option<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the deploy is not applied twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TestCheck {
  /// The definition to try: its `kind` and `config`.
  pub definition: CheckConfigValue,
  /// Where it runs: a location id from `list_locations`.
  pub location_id: String,
  /// The project, by slug, from `list_projects`; resolves `{{NAME}}`
  /// secrets and variables as that project's checks would.
  pub project: String,
  /// And as its checks in this environment would; from `list_environments`.
  pub environment_id: Option<String>,
  /// One of the project's tunnels, from `list_tunnels`, to route this test through.
  pub tunnel_id: Option<String>,
  pub timeout_ms: Option<u32>,
  /// Values for `{{NAME}}` in this test only, by name, over any secret of
  /// the same name. Redacted from the result like secrets.
  #[serde(default)]
  pub env: std::collections::BTreeMap<String, String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the test is not queued twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// An environment of the check's project from `list_environments`; an
  /// empty string runs it with the project's values alone.
  pub environment_id: Option<String>,
  /// A tunnel of the check's project from `list_tunnels`; an empty string
  /// removes the tunnel.
  pub tunnel_id: Option<String>,
  /// Replaces the check's own variable values.
  pub variables: Option<std::collections::BTreeMap<String, String>>,
  /// The `version` the edit starts from, as `get_check` returned it. If the
  /// check changed since, the update fails instead of overwriting the newer
  /// edit.
  pub version: Option<i32>,
  pub name: Option<String>,
  pub enabled: Option<bool>,
  pub interval_seconds: Option<u32>,
  pub timeout_ms: Option<u32>,
  pub retries: Option<u8>,
  pub degraded_ms: Option<u32>,
  pub failure_threshold: Option<u8>,
  pub recovery_threshold: Option<u8>,
  /// Seconds a failed attempt waits before its retry, up to 600.
  pub retry_delay_seconds: Option<u32>,
  /// `fixed`, `linear` or `exponential`: how the wait grows per retry.
  pub retry_backoff: Option<String>,
  /// Retry a failed attempt from another of the check's locations.
  pub retry_elsewhere: Option<bool>,
  /// `critical`, `major` or `minor`: the severity of incidents it opens.
  pub severity: Option<String>,
  /// Locations that must be failing before an incident opens.
  pub location_quorum: Option<u8>,
  /// `parallel` or `round_robin`.
  pub run_strategy: Option<String>,
  pub tags: Option<Vec<String>>,
  /// Location ids from `list_locations`.
  pub locations: Option<Vec<String>>,
  /// Labels a runner must carry, every one, to run the check (`gpu`,
  /// `region:eu`); runners carry what they advertise. An empty list lets
  /// any runner at its locations run it.
  pub runner_labels: Option<Vec<String>>,
  /// Keys of the check's `config` to set, shaped as `create_check` describes
  /// for its kind; `null` removes a key. The kind cannot change.
  pub config: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListLocations {
  /// The project, by slug, from `list_projects`: only the locations it may
  /// pick for its checks, tests, suites and sessions. Without it, every
  /// location of the organization and the shared ones.
  pub project: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListVariables {
  /// The project, by slug, from `list_projects`: what its checks read, its
  /// own, its environments' and the organization's. Without it, the
  /// organization's own and every project's.
  pub project: Option<String>,
  /// With `project`: one of its environments by name, from
  /// `list_environments`, to list only what checks in it read.
  pub environment: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetVariable {
  /// `UPPER_SNAKE_CASE`.
  pub name: String,
  /// The value. For a secret, sealed and never shown again; leave out for
  /// one read from `store`.
  #[serde(default)]
  pub value: Option<String>,
  /// Seal it as a secret: redacted from every run, artifact and answer.
  /// The value still passes through this conversation, so when the
  /// organization keeps it in a secret store, name `store` and `reference`
  /// instead and the value never reaches the agent.
  #[serde(default)]
  pub secret: bool,
  /// A secret read from this store of the organization's when a run needs
  /// it, by name.
  pub store: Option<String>,
  /// Where in `store` the value is, such as `web/stripe#api_key`.
  pub reference: Option<String>,
  /// The project, by slug, from `list_projects`; leave out for a variable
  /// every project reads.
  pub project: Option<String>,
  /// With `project`: one of its environments from `list_environments`,
  /// whose checks read this value over the project's.
  pub environment_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateProject {
  /// What people call it.
  pub name: String,
  /// Made from the name when left out.
  pub slug: Option<String>,
  pub description: Option<String>,
  /// What everyone in the organization gets: `member` (the default),
  /// `viewer`, `admin` or `none`, which leaves it to the people added.
  pub default_access: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateEnvironment {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Such as `staging` or `production`.
  pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RenameEnvironment {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The environment's id, from `list_environments`.
  pub id: String,
  pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteVariable {
  pub name: String,
  /// The project, by slug, from `list_projects`; leave out for one of the
  /// organization's own.
  pub project: Option<String>,
  /// With `project`: the environment it belongs to, from
  /// `list_environments`.
  pub environment_id: Option<String>,
  /// Accept that the checks reading it read a broader value of the name
  /// instead. Without it, a variable checks read is refused, with what they
  /// would read.
  #[serde(default)]
  pub fallback: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MuteCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// How long to stay quiet; omit to unmute.
  pub minutes: Option<u32>,
  /// Why, shown on the check while it is muted, e.g. a known flaky
  /// dependency and who is fixing it.
  pub reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ResolveIncident {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// Added to the timeline.
  pub note: Option<String>,
  /// It was a false alarm: left out of incident counts and times.
  #[serde(default)]
  pub not_an_incident: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MoveChecks {
  /// The project the checks are in now, by slug, from `list_projects`.
  pub project: String,
  /// Check ids.
  pub checks: Vec<String>,
  /// The project they move to, by slug. Moving needs member in both.
  pub to: String,
  /// This project's environments by name, each to the target's it maps to,
  /// or null to run without one; unnamed ones map to the target's of the
  /// same name.
  #[serde(default)]
  pub environments: std::collections::BTreeMap<String, Option<String>>,
  /// The target's tunnel, by name, for the checks that go through one.
  pub tunnel: Option<String>,
  /// Answer what would happen, per check, without moving anything. Show
  /// the user the plan's warnings and refusals before moving for real.
  #[serde(default)]
  pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TriggerChecks {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  #[serde(default)]
  pub tags: Vec<String>,
  /// Check ids.
  #[serde(default)]
  pub checks: Vec<String>,
  /// Every check of the project.
  #[serde(default)]
  pub all: bool,
  /// Only from these locations, by slug.
  #[serde(default)]
  pub locations: Vec<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the batch is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StartSuiteRun {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Runs the files and tests of this earlier suite run again. Without it,
  /// `manifest` and `listing` name what `ferricheck run` uploaded.
  pub rerun_of: Option<String>,
  /// With `rerun_of`: only the tests without a final pass there.
  #[serde(default)]
  pub only_failed: bool,
  /// The digest of an uploaded manifest of the suite's files.
  pub manifest: Option<String>,
  /// The digest of the uploaded blob holding ferridriver's listing.
  pub listing: Option<String>,
  /// `test` for specs, `bdd` for Cucumber features.
  pub mode: Option<String>,
  /// The suite's directory inside the manifest.
  pub workdir: Option<String>,
  /// One of the project's environments, by name.
  pub environment: Option<String>,
  /// The location, by slug.
  pub location: Option<String>,
  #[serde(default)]
  pub labels: Vec<String>,
  /// Stop once this many tests have failed.
  pub max_failures: Option<u32>,
  /// Retries per test.
  pub retries: Option<u32>,
  /// ferridriver workers per unit.
  pub workers: Option<u16>,
  /// Secrets and variables the suite reads, by name.
  #[serde(default)]
  pub env: Vec<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the run is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SuiteFile {
  /// Relative to the suite's root, `/`-separated: `tests/checkout.spec.ts`,
  /// `ferridriver.config.ts`, `features/steps.ts`.
  pub path: String,
  /// The file's text.
  pub content: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RunSuiteFiles {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Every file the suite needs: its specs or features, its ferridriver
  /// config, and the fixtures and helpers they import, at most 200 files of
  /// 512 KiB and 4 MiB in all. Packages from `node_modules` are not
  /// shipped; import only what ferridriver serves (`@ferridriver/test`,
  /// `@playwright/test`, `@cucumber/cucumber`) and Node's own modules.
  pub files: Vec<SuiteFile>,
  /// `test` for JS/TS specs (the default), `bdd` for Cucumber features.
  pub mode: Option<String>,
  /// The config file among `files`, when it is not named as ferridriver
  /// looks for one.
  pub config: Option<String>,
  /// The suite the run belongs to, by its source, such as `acme/web:e2e`:
  /// a run of the same suite shares its history and mutes. `default` when
  /// absent.
  pub source: Option<String>,
  /// One of the project's environments, by name, whose values the suite
  /// reads.
  pub environment: Option<String>,
  /// The location, by slug.
  pub location: Option<String>,
  #[serde(default)]
  pub labels: Vec<String>,
  /// Retries per test.
  pub retries: Option<u32>,
  /// Secrets and variables the suite reads, by name.
  #[serde(default)]
  pub env: Vec<String>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the run is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSuiteRuns {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// One suite's runs, by its id from `list_suites`.
  pub suite: Option<String>,
  /// Branches starting with this.
  pub branch: Option<String>,
  /// `running`, `passed`, `failed`, `not_judged` or `cancelled`.
  pub status: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSuites {
  /// The project, by slug, from `list_projects`.
  pub project: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSuiteTests {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The suite's id, from `list_suites`.
  pub suite: String,
  /// `flaky` (the default), `failing`, `slowest` or `all`.
  pub view: Option<String>,
  /// The branch to read; the suite's default branch when absent.
  pub branch: Option<String>,
  /// How many days back, 1 to 90; 30 by default.
  pub days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MuteTest {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The test's id, from `list_suite_tests` or `list_failing_tests`.
  pub test: String,
  /// Why, shown wherever the mute is.
  pub reason: String,
  /// How long, 1 to 90 days; 14 by default.
  pub days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UnmuteTest {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The test's id.
  pub test: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FailingTests {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The suite run's id.
  pub id: String,
  /// Also list tests that failed and then passed on a retry.
  #[serde(default)]
  pub include_flaky: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VisualChanges {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// A suite run's id: its screenshots that changed, are new or could not be taken.
  pub suite_run_id: Option<String>,
  /// A browser check's id: its recent screenshot changes, newest first.
  pub check_id: Option<String>,
  /// `unreviewed` (the default), `approved`, `rejected`, or `all`.
  pub review: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReviewVisualChanges {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Comparison ids from `list_visual_changes`.
  pub comparisons: Vec<String>,
  /// `approve` makes each screenshot the baseline for its branch; `reject`
  /// keeps the baseline and marks the change as wrong.
  pub decision: String,
  /// Why, for the audit log and whoever looks at the change next.
  pub comment: Option<String>,
  /// The token the first call answered with. Pass it only once the user has
  /// approved the plan that came with it.
  pub confirmation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MergeVisualBaselines {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The branch whose baselines move onto the project's default branch.
  pub branch: String,
  /// Report what would move without moving it.
  #[serde(default)]
  pub dry_run: bool,
  /// The token the first call answered with. Pass it only once the user has
  /// approved the plan that came with it.
  pub confirmation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StartAgentRun {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// What a user should be able to do, in plain words: "sign in and add a
  /// product to the cart".
  pub goal: String,
  /// Where the journey starts.
  pub url: String,
  /// Where the browser opens and the check is tried: a location id from
  /// `list_locations`.
  pub location_id: String,
  /// Variables the agent may have typed into the site, by name.
  #[serde(default)]
  pub credentials: Vec<String>,
  /// One of the project's tunnels, from `list_tunnels`, for the agent's browser.
  pub tunnel_id: Option<String>,
  /// Browser engine (`chromium` by default, `firefox`, `webkit`, or `lightpanda`).
  pub browser: Option<String>,
  /// Device preset name (e.g. `iPhone 15`, `Pixel 7`).
  pub device: Option<String>,
  /// Custom viewport width and height in pixels (200 to 4000), overriding device.
  pub viewport: Option<ViewportInput>,
  /// Preferred color scheme (`light` or `dark`).
  pub color_scheme: Option<String>,
  /// BCP 47 locale (e.g. `en-GB`).
  pub locale: Option<String>,
  /// IANA time zone (e.g. `Europe/Berlin`).
  pub timezone: Option<String>,
  /// Emulated geolocation.
  pub geolocation: Option<GeolocationInput>,
  /// Extra HTTP headers added to every request of the agent's browser session (max 32).
  /// Values may reference project variables or secrets as `{{NAME}}`.
  #[serde(default)]
  pub extra_headers: Option<Vec<HeaderInput>>,
  /// Any unique string; send the same one when retrying a call that timed
  /// out, and the run is not started twice.
  pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetAgentRun {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// Wait up to this many seconds, at most 120, for the run to be over.
  pub wait_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ApproveAgentAction {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The agent run's id.
  pub run_id: String,
  /// The action's id, from the run's `actions`.
  pub action_id: String,
  /// true to approve and carry it out, false to reject it.
  pub approve: bool,
  /// Why, for a rejection: the agent is told if it is still working.
  pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitFor {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  pub id: String,
  /// The most seconds to wait, 1 to 120; 30 when left out.
  pub timeout_seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateSlo {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Display name for the SLO (1 to 128 characters).
  pub name: String,
  /// Optional description of the objective.
  pub description: Option<String>,
  /// Check ids in this project covered by the SLO; omit or leave empty for none.
  #[serde(default)]
  pub check_ids: Vec<String>,
  /// SLI mode: `availability` (default) or `latency_budget`.
  pub sli_kind: Option<String>,
  /// Required positive threshold in milliseconds when `sli_kind` is `latency_budget`.
  pub latency_threshold_ms: Option<u32>,
  /// Target attainment percentage strictly between 0 and 100 (e.g. `99.9`).
  pub target_pct: f64,
  /// Rolling compliance window in days (1 to 90; default 28).
  pub window_days: Option<u16>,
  /// Minimum judged runs in a rule's long window before alerting (default 20).
  pub min_runs_for_alert: Option<u32>,
  /// Whether the SLO is actively evaluated (default true).
  pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListChangeEvents {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Include events occurring at or after this RFC 3339 timestamp.
  pub since: Option<String>,
  /// Include events occurring at or before this RFC 3339 timestamp.
  pub until: Option<String>,
  /// Filter by kind: `deploy`, `config`, `feature_flag`, `incident`, or `other`.
  pub kind: Option<String>,
  /// Filter by environment name.
  pub environment: Option<String>,
  /// Maximum number of events to return (1 to 200; default 50).
  pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateChangeEvent {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Category: `deploy` (default), `config`, `feature_flag`, `incident`, or `other`.
  pub kind: Option<String>,
  /// Short headline describing the change (1 to 200 characters).
  pub title: String,
  /// Release tag or version string (e.g. `v2.4.0`).
  pub version: Option<String>,
  /// Target environment name (e.g. `production`, `staging`).
  pub environment: Option<String>,
  /// Git commit SHA associated with the change.
  pub commit_sha: Option<String>,
  /// Link to the release, PR, workflow run, or ticket (`http` or `https`).
  pub url: Option<String>,
  /// Origin system recording the event (defaults to `mcp`).
  pub source: Option<String>,
  /// Optional short summary stored under `metadata.summary`.
  pub summary: Option<String>,
  /// Optional structured JSON object metadata (at most 16 KiB).
  pub metadata: Option<Map<String, Value>>,
  /// When the change occurred in RFC 3339 format (defaults to now).
  pub occurred_at: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RotateBotAuthKey {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Hours any currently active signing key stays in `retiring` state before expiring (1 to 720, default 24).
  pub grace_period_hours: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RevokeBotAuthKey {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// RFC 7638 JWK thumbprint or signing key UUID, from `list_bot_auth_keys`.
  pub key_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListAgentRuns {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Only agent runs for this incident UUID.
  pub incident_id: Option<String>,
  /// How many runs to return, newest first (default 50, at most 200).
  pub limit: Option<u32>,
  /// The `nextCursor` an earlier page answered, for older runs.
  pub before: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RejectAgentAction {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The agent run's id.
  pub run_id: String,
  /// The proposed action's id, from the run's `actions`.
  pub action_id: String,
  /// Why the action was rejected; shown to the agent if the run is still active.
  pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteCheck {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The check's UUID, from `list_checks`.
  pub id: String,
  /// The token the first call answered with. Pass it only once the user has
  /// approved the plan that came with it.
  pub confirmation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateBrowserProfile {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// Profile name of letters, digits, `-`, `_` and `.` (e.g. `shop-admin`).
  pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnswerSessionHumanRequest {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live session's UUID.
  pub session_id: String,
  /// The pending human request's UUID, from `get_session` (`humanRequest.id`) or `request_human`.
  pub request_id: String,
  /// `done` (the requested action is complete) or `gave_up`.
  pub answer: String,
}

// ── In-band browser automation tools (`?toolsets=browser`) ──

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionSnapshot {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// Output format: `aria` (default compact accessibility tree) or `markdown` (readable page Markdown).
  pub format: Option<String>,
  /// CSS selector or landmark to scope the snapshot to (e.g. `main`, `#checkout-form`).
  pub selector: Option<String>,
  /// Keep only interactive elements (buttons, links, inputs, tabs, dialogs) plus containing headings/landmarks.
  pub interactive_only: Option<bool>,
  /// Accessibility tree depth limit (`-1` or omit for unlimited, `0` for root only).
  pub depth: Option<i32>,
  /// Maximum characters to return before truncating cleanly at a UTF-8 boundary.
  pub max_chars: Option<u32>,
  /// Track key for incremental diff snapshots: subsequent calls with the same key return only changed/new nodes.
  pub track: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionRunScript {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// Inline JavaScript source executed with `page`, `context`, `request`, `expect`, `args`, `vars`, and `console` in scope. Top-level `await` and `return <value>` work.
  pub code: String,
  /// Positional values bound to the `args` array inside the script (never interpolated into `code`).
  pub args: Option<Vec<Value>>,
  /// Per-script wall-clock timeout override in milliseconds.
  pub timeout_ms: Option<u64>,
  /// Also return generated test code for actions performed: `ts`, `rust`, or `gherkin`.
  pub code_language: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionScreenshot {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// CSS selector to screenshot a specific element instead of the viewport.
  pub selector: Option<String>,
  /// Capture the full scrollable page instead of only the viewport (default false).
  pub full_page: Option<bool>,
  /// Image format: `png` (default), `jpeg`, or `webp`.
  pub format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionSearchPage {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// Text or regular expression pattern to search for in the current page.
  pub query: String,
  /// Treat `query` as a regular expression (default false).
  pub regex: Option<bool>,
  /// Case-sensitive search (default false).
  pub case_sensitive: Option<bool>,
  /// CSS selector to scope the search.
  pub selector: Option<String>,
  /// Maximum matches to return (default 25).
  pub max_results: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionDiagnostics {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// Diagnostic view: omit or `summary` for console errors, network summary, and page URL/title; or pass a ferridriver diagnostic type (`console`, `network`, `audit`, `accessibility`, `page_quality`, `heap_summary`, `trace_start`, `trace_stop`, `trace_insight`, `coverage_start`, `coverage_stop`).
  pub kind: Option<String>,
  /// For `console`: filter level (`error`, `warn`, `log`, `info`, `debug`, `all`).
  pub level: Option<String>,
  /// Case-insensitive substring filter against console message text or network URL.
  pub filter: Option<String>,
  /// Maximum entries to return (default 50, at most 200).
  pub limit: Option<u32>,
  /// For `audit`: Lighthouse preset (`mobile` or `desktop`).
  pub preset: Option<String>,
  /// For `audit`/`accessibility`/`page_quality`: output format (`markdown` or `json`).
  pub format: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionWebMcpTools {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// Milliseconds to wait for the page to answer.
  pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionWebMcpCall {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// `WebMCP` tool name, from `session_webmcp_tools`.
  pub name: String,
  /// JSON object matching the `WebMCP` tool's `inputSchema` (default `{}`).
  pub arguments: Option<Map<String, Value>>,
  /// Frame name or URL when multiple frames register the same tool name.
  pub frame: Option<String>,
  /// Tool source: `webmcp` or `devtools_3p`.
  pub source: Option<String>,
  /// Milliseconds before canceling the call in the page.
  pub timeout_ms: Option<u64>,
  /// Single-use confirmation token returned by a prior `confirmation_required` challenge for consequential `WebMCP` tools.
  pub confirmation_token: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionRunBdd {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// Inline Gherkin `.feature` text to execute on the live page (mutually exclusive with `features`).
  #[serde(alias = "gherkin")]
  pub feature: Option<String>,
  /// Feature file paths or globs on the runner (mutually exclusive with `feature`).
  pub features: Option<Vec<String>>,
  /// JS/TS Cucumber step-definition file globs added on top of built-in Rust steps.
  pub steps: Option<Vec<String>>,
  /// Cucumber tag filter expression (e.g. `@smoke and not @wip`).
  pub tags: Option<String>,
  /// Run only scenarios whose name contains this substring.
  pub grep: Option<String>,
  /// Parse and report scenarios without executing steps (default false).
  pub dry_run: Option<bool>,
  /// Stop after the first failing scenario (default false).
  pub fail_fast: Option<bool>,
  /// Treat undefined or pending steps as failures (default false).
  pub strict: Option<bool>,
  /// Per-step timeout in milliseconds.
  pub step_timeout_ms: Option<u64>,
  /// JSON object exposed to JS steps as `this.parameters`.
  pub world_parameters: Option<Value>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SessionExtract {
  /// The project, by slug, from `list_projects`.
  pub project: String,
  /// The live `mcp` session's UUID, from `create_session`.
  pub session_id: String,
  /// Plain-language instruction describing what structured data to extract from the current page.
  pub instruction: String,
  /// Optional JSON Schema describing the desired structured JSON output; validated before capturing the page.
  pub schema: Option<Value>,
  /// Optional CSS selector or landmark to scope extraction (e.g. `main`, `#pricing`).
  pub selector: Option<String>,
  /// Maximum Markdown snapshot characters to capture (default 32000, clamped to 500..=64000).
  pub max_chars: Option<u32>,
}

pub(super) const DEFAULT_WAIT_SECONDS: u32 = 30;
pub(super) const MAX_TOOL_WAIT_SECONDS: u32 = 120;
/// How long `request_human` waits for a person by default, and at most.
pub(super) const DEFAULT_HUMAN_WAIT_SECONDS: u32 = 300;
pub(super) const MAX_HUMAN_WAIT_SECONDS: u32 = 900;
