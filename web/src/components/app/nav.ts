import {
  Activity,
  BarChart3,
  Bell,
  Braces,
  CalendarClock,
  Cable,
  CircleAlert,
  FileChartColumn,
  FlaskConical,
  FolderKanban,
  Gauge,
  GitCommitHorizontal,
  ListChecks,
  MapPin,
  Megaphone,
  MonitorPlay,
  Settings,
  Sparkles,
  Target,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { Schemas } from "#/api/client";
import type { SectionKey } from "#/lib/navigation";

const ICONS: Record<SectionKey, LucideIcon> = {
  home: FolderKanban,
  checks: ListChecks,
  runs: Activity,
  slos: Target,
  incidents: CircleAlert,
  maintenance: CalendarClock,
  "change-events": GitCommitHorizontal,
  alerts: Bell,
  suites: FlaskConical,
  sessions: MonitorPlay,
  agent: Sparkles,
  variables: Braces,
  tunnels: Cable,
  locations: MapPin,
  "status-pages": Megaphone,
  reports: FileChartColumn,
  usage: BarChart3,
  settings: Settings,
};

/** A section's icon; a project's overview reads as a gauge, the organization's home as its projects. */
export function sectionIcon(key: SectionKey, inProject: boolean): LucideIcon {
  return key === "home" && inProject ? Gauge : ICONS[key];
}

/** The projects a person opened last, most recent first; an archived one is left out. */
export function recentProjects(projects: Schemas["Project"][], count = 3) {
  return projects
    .filter((p) => p.visitedAt && !p.archivedAt)
    .sort((a, b) => (b.visitedAt ?? "").localeCompare(a.visitedAt ?? ""))
    .slice(0, count);
}

export function initials(name: string) {
  return name
    .split(/\s+/)
    .map((part) => part[0])
    .join("")
    .slice(0, 2)
    .toUpperCase();
}
