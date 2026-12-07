// The app's one navigation declaration. The sidebar, the settings menus,
// Find, the project switcher and the end-to-end specs all read it, so it
// imports nothing: the specs load it outside the app's module graph.

/** What a person must hold to see an entry; every condition given must hold. */
export type Gate = {
  /** An organization-wide action (`OrgAction`). */
  org?: string;
  /** An action in the project the page is in (`ProjectAction`). */
  project?: string;
  /** A role in the organization above guest. */
  member?: true;
};

/** The sections of the sidebar, each a page at both levels. */
export type SectionKey =
  | "home"
  | "checks"
  | "runs"
  | "slos"
  | "incidents"
  | "maintenance"
  | "change-events"
  | "alerts"
  | "suites"
  | "sessions"
  | "agent"
  | "variables"
  | "tunnels"
  | "locations"
  | "status-pages"
  | "reports"
  | "usage"
  | "settings";

export type Level = "organization" | "project";

/**
 * A routed tab of a section's page: the index tab is the section's own
 * path, the others a segment below it.
 */
export type Tab = {
  key: string;
  label: string;
  /** Below the section's path; the default tab is "". */
  path: string;
  /** The level it exists at; both when absent. */
  level?: Level;
  gate?: Gate;
};

export type Entry = {
  key: SectionKey;
  label: string;
  /** The first entry's label inside a project; every other entry keeps its label. */
  projectLabel?: string;
  /** The path below `/$org` and below `/$org/$project`. */
  path: string;
  /** Entries of one group sit together between quiet separators. */
  group: number;
  /** The level it exists at; both when absent. */
  level?: Level;
  gate?: Gate;
  /** A section whose page is routed tabs lists them here, the default first. */
  tabs?: readonly Tab[];
};

export const ALERT_TABS: readonly Tab[] = [
  { key: "routes", label: "Routes", path: "" },
  { key: "channels", label: "Channels", path: "channels", gate: { org: "alerts.read" } },
  { key: "escalation", label: "Escalation policies", path: "escalation", gate: { org: "alerts.read" } },
  { key: "on-call", label: "On call", path: "on-call", gate: { org: "alerts.read" } },
  { key: "deliveries", label: "Deliveries", path: "deliveries", gate: { org: "alerts.read" } },
];

export const INCIDENT_TABS: readonly Tab[] = [
  { key: "incidents", label: "Incidents", path: "" },
  { key: "follow-ups", label: "Follow-ups", path: "follow-ups" },
];

export const VARIABLE_TABS: readonly Tab[] = [
  { key: "variables", label: "Variables", path: "" },
  { key: "environments", label: "Environments", path: "environments" },
  { key: "files", label: "Files", path: "files" },
  { key: "stores", label: "Stores", path: "stores", level: "organization", gate: { member: true } },
];

export const SUITE_TABS: readonly Tab[] = [
  { key: "suites", label: "Suites", path: "" },
  { key: "runs", label: "Runs", path: "runs" },
];

export const SESSION_TABS: readonly Tab[] = [
  { key: "sessions", label: "Sessions", path: "" },
  { key: "profiles", label: "Profiles", path: "profiles" },
];

export const SIDEBAR_GROUP_LABELS: Record<number, string | undefined> = {
  0: undefined,
  1: "Monitor",
  2: "Respond",
  3: "Test & Automate",
  4: "Infrastructure",
};

export const SIDEBAR: readonly Entry[] = [
  { key: "home", label: "Projects", projectLabel: "Overview", path: "", group: 0 },
  { key: "checks", label: "Checks", path: "checks", group: 1 },
  { key: "runs", label: "Runs", path: "runs", group: 1 },
  { key: "slos", label: "SLOs", path: "slos", group: 1, level: "project" },
  { key: "status-pages", label: "Status pages", path: "status-pages", group: 1 },
  { key: "reports", label: "Reports", path: "reports", group: 1 },
  { key: "incidents", label: "Incidents", path: "incidents", group: 2, tabs: INCIDENT_TABS },
  { key: "alerts", label: "Alerts", path: "alerts", group: 2, tabs: ALERT_TABS },
  { key: "maintenance", label: "Maintenance", path: "maintenance", group: 2 },
  { key: "change-events", label: "Change events", path: "change-events", group: 2, level: "project" },
  { key: "suites", label: "Suites", path: "suites", group: 3, tabs: SUITE_TABS },
  { key: "sessions", label: "Sessions", path: "sessions", group: 3, tabs: SESSION_TABS },
  { key: "agent", label: "Agent runs", path: "agent-runs", group: 3 },
  { key: "variables", label: "Variables", path: "variables", group: 4, tabs: VARIABLE_TABS },
  { key: "tunnels", label: "Tunnels", path: "tunnels", group: 4 },
  { key: "locations", label: "Locations", path: "locations", group: 4 },
];

export const USAGE: Entry = { key: "usage", label: "Usage", path: "usage", group: 5, gate: { member: true } };
export const SETTINGS: Entry = { key: "settings", label: "Settings", path: "settings", group: 5 };

/** The entries at the sidebar's foot, under the sections: Usage, then Settings. */
export const FOOT: readonly Entry[] = [USAGE, SETTINGS];

/** The entry of a section, by its key. */
export function sectionEntry(key: SectionKey): Entry {
  const entry = [...SIDEBAR, ...FOOT].find((candidate) => candidate.key === key);
  if (!entry) throw new Error(`no section ${key}`);
  return entry;
}

/** Whether `entry` exists at the level the page is at. */
export function entryVisibleAt(entry: Pick<Entry, "level">, inProject: boolean): boolean {
  const level: Level = inProject ? "project" : "organization";
  return !entry.level || entry.level === level;
}

/** An entry's label at the level the page is at. */
export function entryLabel(entry: Entry, inProject: boolean): string {
  return inProject ? (entry.projectLabel ?? entry.label) : entry.label;
}

/** An entry's page: `/acme/checks`, or `/acme/web/checks` inside Web. */
export function entryPath(entry: Pick<Entry, "path">, org: string, project?: string | null): string {
  const base = project ? `/${org}/${project}` : `/${org}`;
  return entry.path ? `${base}/${entry.path}` : base;
}

/** The tabs of `entry` at the level the page is at, before any gate. */
export function tabsAt(entry: Pick<Entry, "tabs">, inProject: boolean): readonly Tab[] {
  const level: Level = inProject ? "project" : "organization";
  return (entry.tabs ?? []).filter((tab) => !tab.level || tab.level === level);
}

/** A tab's page: `/acme/alerts/channels`, or `/acme/web/alerts` for the default tab. */
export function tabPath(entry: Pick<Entry, "path">, tab: Pick<Tab, "path">, org: string, project?: string | null) {
  const section = entryPath(entry, org, project);
  return tab.path ? `${section}/${tab.path}` : section;
}

export type SettingsKind = Level | "account";

export type SettingsItem = { key: string; label: string; path: string; gate?: Gate; billing?: true };
export type SettingsGroup = { label: string; items: SettingsItem[] };

/**
 * How the organization itself is configured; what people work with day to
 * day is in the sidebar. The paths are below `.../settings`; General is
 * `.../settings` itself.
 */
export const ORG_SETTINGS: readonly SettingsGroup[] = [
  {
    label: "Organization",
    items: [
      { key: "general", label: "General", path: "" },
      { key: "members", label: "Members", path: "members", gate: { org: "members.manage" } },
      { key: "roles", label: "Roles", path: "roles", gate: { org: "members.manage" } },
      { key: "ai", label: "AI", path: "ai", gate: { org: "billing.manage" } },
      { key: "billing", label: "Billing", path: "billing", gate: { member: true }, billing: true },
      { key: "observability", label: "Observability", path: "observability", gate: { org: "organization.edit" } },
      { key: "data", label: "Data", path: "data", gate: { org: "organization.edit" } },
    ],
  },
  {
    label: "Security",
    items: [
      { key: "api-keys", label: "API keys", path: "api-keys", gate: { org: "keys.manage" } },
      { key: "agents", label: "Connected agents", path: "agents", gate: { org: "agents.manage" } },
      { key: "sso", label: "Single sign-on", path: "sso", gate: { org: "sso.manage" } },
      { key: "network", label: "Network", path: "network", gate: { org: "network.manage" } },
      { key: "audit", label: "Audit log", path: "audit", gate: { org: "audit.read" } },
      {
        key: "audit-destinations",
        label: "Audit destinations",
        path: "audit-destinations",
        gate: { org: "audit.read" },
      },
    ],
  },
];

export const PROJECT_SETTINGS: readonly SettingsGroup[] = [
  {
    label: "Project",
    items: [
      { key: "general", label: "General", path: "" },
      { key: "access", label: "Access", path: "access" },
      { key: "agent", label: "Agent", path: "agent" },
      { key: "audit", label: "Audit log", path: "audit", gate: { project: "audit.read" } },
      { key: "bot-auth", label: "Web Bot Auth", path: "bot-auth" },
      { key: "ci", label: "CI", path: "ci" },
      { key: "share-links", label: "Share links", path: "share-links" },
    ],
  },
];

/**
 * The person's own settings, at `/account`, whatever organization is
 * open: who they are, how they sign in, and the agents they connected in
 * every organization.
 */
export const ACCOUNT_SETTINGS: readonly SettingsGroup[] = [
  {
    label: "Account",
    items: [
      { key: "profile", label: "Profile", path: "" },
      { key: "security", label: "Security", path: "security" },
      { key: "paging", label: "Paging", path: "paging" },
      { key: "agents", label: "Connected agents", path: "agents" },
    ],
  },
];

export function settingsGroups(kind: SettingsKind): readonly SettingsGroup[] {
  if (kind === "account") return ACCOUNT_SETTINGS;
  return kind === "project" ? PROJECT_SETTINGS : ORG_SETTINGS;
}

/** An account settings page's path: `/account/security`, or `/account` for Profile. */
export function accountPath(item: Pick<SettingsItem, "path">): string {
  return item.path ? `/account/${item.path}` : "/account";
}

/** A settings page's path: `/acme/settings/members`, or `/acme/web/settings` for General. */
export function settingsPath(item: Pick<SettingsItem, "path">, org: string, project?: string | null): string {
  const base = project ? `/${org}/${project}/settings` : `/${org}/settings`;
  return item.path ? `${base}/${item.path}` : base;
}

/** What a person holds, as the API answers it, for deciding what they see. */
export type Rights = {
  org: (action: string) => boolean;
  project: (action: string) => boolean;
  member: boolean;
};

export function allowed(gate: Gate | undefined, rights: Rights): boolean {
  if (!gate) return true;
  if (gate.org && !rights.org(gate.org)) return false;
  if (gate.project && !rights.project(gate.project)) return false;
  if (gate.member && !rights.member) return false;
  return true;
}

const SECTIONS = new Map([...SIDEBAR, ...FOOT].filter((entry) => entry.path).map((entry) => [entry.path, entry]));

/**
 * Where choosing `to` in the project switcher goes from `pathname`, with
 * `from` the project the page is in (none at organization level) and `to`
 * none for All projects. The section stays: a list stays the same list, a
 * section's tab the same tab where the other level has it, a detail page
 * lands on its section's list, since the object is not in the other
 * project, and a settings page stays the same settings page where the
 * other level has it, or that level's General. A page that is no section
 * lands on the overview.
 */
export function switchedPath(pathname: string, org: string, from: string | undefined, to: string | null): string {
  const segments = pathname.split("/").filter(Boolean);
  if (segments[0] !== org) return to ? `/${org}/${to}` : `/${org}`;
  const rest = from && segments[1] === from ? segments.slice(2) : segments.slice(1);
  const [section, page] = rest;
  const base = to ? `/${org}/${to}` : `/${org}`;
  if (!section) return base;
  if (section === "settings") {
    const kind: SettingsKind = to ? "project" : "organization";
    const kept = settingsGroups(kind)
      .flatMap((group) => group.items)
      .some((item) => item.path && item.path === page);
    return kept ? `${base}/settings/${page}` : `${base}/settings`;
  }
  const entry = SECTIONS.get(section);
  if (!entry || !entryVisibleAt(entry, Boolean(to))) return base;
  const kept = page && tabsAt(entry, Boolean(to)).some((tab) => tab.path && tab.path === page);
  return kept ? `${base}/${section}/${page}` : `${base}/${section}`;
}

/**
 * The window title from the page's trail, last segment first, then the
 * project and the organization: "Intranet wiki · Checks · Web · Acme".
 */
export function trailTitle(trail: readonly string[], project: string | undefined, org: string | undefined): string {
  return [...[...trail].reverse(), project, org].filter(Boolean).join(" · ") || "ferricheck";
}
