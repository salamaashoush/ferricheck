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
  | "incidents"
  | "maintenance"
  | "suites"
  | "sessions"
  | "drafts"
  | "tunnels"
  | "locations"
  | "status-pages"
  | "reports"
  | "settings";

export type Entry = {
  key: SectionKey;
  label: string;
  /** The first entry's label inside a project; every other entry keeps its label. */
  projectLabel?: string;
  /** The path below `/$org` and below `/$org/$project`. */
  path: string;
  /** Entries of one group sit together between quiet separators. */
  group: number;
  gate?: Gate;
};

export const SIDEBAR: readonly Entry[] = [
  { key: "home", label: "Projects", projectLabel: "Overview", path: "", group: 0 },
  { key: "checks", label: "Checks", path: "checks", group: 1 },
  { key: "runs", label: "Runs", path: "runs", group: 1 },
  { key: "incidents", label: "Incidents", path: "incidents", group: 1 },
  { key: "maintenance", label: "Maintenance", path: "maintenance", group: 1 },
  { key: "suites", label: "Suites", path: "suites", group: 2 },
  { key: "sessions", label: "Sessions", path: "sessions", group: 2 },
  { key: "drafts", label: "AI drafts", path: "drafts", group: 2 },
  { key: "tunnels", label: "Tunnels", path: "tunnels", group: 3 },
  { key: "locations", label: "Locations", path: "locations", group: 3 },
  { key: "status-pages", label: "Status pages", path: "status-pages", group: 4 },
  { key: "reports", label: "Reports", path: "reports", group: 4 },
];

export const SETTINGS: Entry = { key: "settings", label: "Settings", path: "settings", group: 5 };

/** An entry's label at the level the page is at. */
export function entryLabel(entry: Entry, inProject: boolean): string {
  return inProject ? (entry.projectLabel ?? entry.label) : entry.label;
}

/** An entry's page: `/acme/checks`, or `/acme/web/checks` inside Web. */
export function entryPath(entry: Pick<Entry, "path">, org: string, project?: string | null): string {
  const base = project ? `/${org}/${project}` : `/${org}`;
  return entry.path ? `${base}/${entry.path}` : base;
}

export type SettingsKind = "organization" | "project";

export type SettingsItem = { key: string; label: string; path: string; gate?: Gate };
export type SettingsGroup = { label: string; items: SettingsItem[] };

/** The paths below `.../settings`; General is `.../settings` itself. */
export const ORG_SETTINGS: readonly SettingsGroup[] = [
  {
    label: "Organization",
    items: [
      { key: "general", label: "General", path: "" },
      { key: "members", label: "Members", path: "members", gate: { org: "members.manage" } },
      { key: "usage", label: "Usage and billing", path: "usage", gate: { member: true } },
      { key: "audit", label: "Audit log", path: "audit", gate: { org: "audit.read" } },
    ],
  },
  {
    label: "Monitoring",
    items: [
      { key: "alerts", label: "Alerts", path: "alerts", gate: { member: true } },
      { key: "observability", label: "Observability", path: "observability", gate: { org: "organization.edit" } },
      { key: "data", label: "Data", path: "data", gate: { org: "organization.edit" } },
    ],
  },
  {
    label: "Configuration",
    items: [
      { key: "variables", label: "Shared variables", path: "variables", gate: { member: true } },
      { key: "secrets", label: "Shared secrets", path: "secrets", gate: { member: true } },
    ],
  },
  {
    label: "Access",
    items: [
      { key: "api-keys", label: "API keys", path: "api-keys", gate: { org: "keys.manage" } },
      { key: "agents", label: "Connected agents", path: "agents", gate: { member: true } },
      { key: "sso", label: "Single sign-on", path: "sso", gate: { org: "sso.manage" } },
    ],
  },
];

export const PROJECT_SETTINGS: readonly SettingsGroup[] = [
  {
    label: "Project",
    items: [
      { key: "general", label: "General", path: "" },
      { key: "access", label: "Access", path: "access" },
      { key: "audit", label: "Audit log", path: "audit", gate: { project: "audit.read" } },
    ],
  },
  {
    label: "Configuration",
    items: [
      { key: "environments", label: "Environments", path: "environments" },
      { key: "variables", label: "Variables and secrets", path: "variables" },
      { key: "browser-files", label: "Browser files", path: "browser-files" },
    ],
  },
  {
    label: "Integrations",
    items: [
      { key: "ci", label: "CI", path: "ci" },
      { key: "alert-routes", label: "Alert routes", path: "alert-routes" },
    ],
  },
];

export function settingsGroups(kind: SettingsKind): readonly SettingsGroup[] {
  return kind === "project" ? PROJECT_SETTINGS : ORG_SETTINGS;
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

const SECTION_PATHS = new Set(SIDEBAR.map((entry) => entry.path).filter(Boolean));

/**
 * Where choosing `to` in the project switcher goes from `pathname`, with
 * `from` the project the page is in (none at organization level) and `to`
 * none for All projects. The section stays: a list stays the same list, a
 * detail page lands on its section's list, since the object is not in the
 * other project, and a settings page stays the same settings page where
 * the other level has it, or that level's General. A page that is no
 * section lands on the overview.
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
  return SECTION_PATHS.has(section) ? `${base}/${section}` : base;
}

/**
 * The window title from the page's trail, last segment first, then the
 * project and the organization: "Intranet wiki · Checks · Web · Acme".
 */
export function trailTitle(trail: readonly string[], project: string | undefined, org: string | undefined): string {
  return [...[...trail].reverse(), project, org].filter(Boolean).join(" · ") || "ferricheck";
}
