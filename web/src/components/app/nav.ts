import {
  Activity,
  CalendarClock,
  CircleAlert,
  FileChartColumn,
  FlaskConical,
  FolderKanban,
  Gauge,
  ListChecks,
  Megaphone,
  MonitorPlay,
  Sparkles,
} from "lucide-react";
import type { ComponentType } from "react";
import type { Schemas } from "#/api/client";

export type Item = {
  to: string;
  label: string;
  icon: ComponentType<{ className?: string }>;
  exact?: boolean;
  /** Open incidents: in this project, in the other projects, or in all of them. */
  badge?: "project" | "others" | "org";
};

export const PROJECT_GROUPS: { label?: string; items: Item[] }[] = [
  {
    items: [
      { to: "/$org/$project", label: "Overview", icon: Gauge, exact: true },
      { to: "/$org/$project/checks", label: "Checks", icon: ListChecks },
      { to: "/$org/$project/incidents", label: "Incidents", icon: CircleAlert, badge: "project" },
      { to: "/$org/$project/runs", label: "Runs", icon: Activity },
      { to: "/$org/$project/maintenance", label: "Maintenance", icon: CalendarClock },
    ],
  },
  {
    label: "Test",
    items: [
      { to: "/$org/$project/suites", label: "Suites", icon: FlaskConical },
      { to: "/$org/$project/sessions", label: "Sessions", icon: MonitorPlay },
      { to: "/$org/$project/drafts", label: "AI drafts", icon: Sparkles },
    ],
  },
];

/** The organization's pages a project's sidebar keeps in reach. */
export const ORG_FROM_PROJECT: Item[] = [
  { to: "/$org/projects", label: "All projects", icon: FolderKanban, badge: "others" },
  { to: "/$org/status-pages", label: "Status pages", icon: Megaphone },
  { to: "/$org/reports", label: "Reports", icon: FileChartColumn },
];

export const ORG_ITEMS: Item[] = [
  { to: "/$org", label: "Overview", icon: Gauge, exact: true },
  { to: "/$org/projects", label: "All projects", icon: FolderKanban },
  { to: "/$org/incidents", label: "Incidents", icon: CircleAlert, badge: "org" },
  { to: "/$org/reports", label: "Reports", icon: FileChartColumn },
  { to: "/$org/status-pages", label: "Status pages", icon: Megaphone },
  { to: "/$org/maintenance", label: "Maintenance", icon: CalendarClock },
];

/** Every page of a project and of the organization, for the command menu. */
export const PROJECT_PAGES = PROJECT_GROUPS.flatMap((group) => group.items);
export const ORG_PAGES = ORG_ITEMS;

/** The projects a person opened last, most recent first. */
export function recentProjects(projects: Schemas["Project"][], count = 3) {
  return projects
    .filter((p) => p.visitedAt)
    .sort((a, b) => (b.visitedAt ?? "").localeCompare(a.visitedAt ?? ""))
    .slice(0, count);
}
