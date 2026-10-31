import { Link } from "@tanstack/react-router";
import type { LinkProps } from "@tanstack/react-router";
import {
  Activity,
  ArrowLeft,
  BarChart3,
  Bell,
  Braces,
  Bot,
  Cable,
  Database,
  FileJson,
  Fingerprint,
  KeyRound,
  Layers,
  Lock,
  MapPin,
  Route as RouteIcon,
  ScrollText,
  Settings,
  ShieldCheck,
  User,
  Users,
  Workflow,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import {
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
} from "#/components/ui/sidebar";

export type SettingsItem = { to: NonNullable<LinkProps["to"]>; label: string; icon: LucideIcon; exact?: boolean };
export type SettingsGroup = { label: string; items: SettingsItem[] };

export const ORG_SETTINGS: SettingsGroup[] = [
  {
    label: "Organization",
    items: [
      { to: "/$org/settings", label: "General", icon: Settings, exact: true },
      { to: "/$org/settings/members", label: "Members", icon: Users },
      { to: "/$org/settings/usage", label: "Usage and billing", icon: BarChart3 },
      { to: "/$org/settings/audit", label: "Audit log", icon: ScrollText },
    ],
  },
  {
    label: "Monitoring",
    items: [
      { to: "/$org/settings/locations", label: "Locations", icon: MapPin },
      { to: "/$org/settings/alerts", label: "Alerts", icon: Bell },
      { to: "/$org/settings/observability", label: "Observability", icon: Activity },
      { to: "/$org/settings/data", label: "Data", icon: Database },
    ],
  },
  {
    label: "Configuration",
    items: [
      { to: "/$org/settings/variables", label: "Shared variables", icon: Braces },
      { to: "/$org/settings/secrets", label: "Shared secrets", icon: Lock },
    ],
  },
  {
    label: "Access",
    items: [
      { to: "/$org/settings/api-keys", label: "API keys", icon: KeyRound },
      { to: "/$org/settings/agents", label: "Connected agents", icon: Bot },
      { to: "/$org/settings/sso", label: "Single sign-on", icon: Fingerprint },
    ],
  },
  { label: "You", items: [{ to: "/$org/account", label: "Account", icon: User }] },
];

export const PROJECT_SETTINGS: SettingsGroup[] = [
  {
    label: "Project",
    items: [
      { to: "/$org/$project/settings", label: "General", icon: Settings, exact: true },
      { to: "/$org/$project/settings/access", label: "Access", icon: ShieldCheck },
      { to: "/$org/$project/settings/audit", label: "Audit log", icon: ScrollText },
    ],
  },
  {
    label: "Configuration",
    items: [
      { to: "/$org/$project/settings/environments", label: "Environments", icon: Layers },
      { to: "/$org/$project/settings/variables", label: "Variables and secrets", icon: Braces },
      { to: "/$org/$project/settings/browser-files", label: "Browser files", icon: FileJson },
    ],
  },
  {
    label: "Connectivity",
    items: [
      { to: "/$org/$project/settings/locations", label: "Locations", icon: MapPin },
      { to: "/$org/$project/settings/tunnels", label: "Tunnels", icon: Cable },
      { to: "/$org/$project/settings/ci", label: "CI", icon: Workflow },
    ],
  },
  { label: "Alerts", items: [{ to: "/$org/$project/settings/alerts", label: "Routes", icon: RouteIcon }] },
];

export type SettingsKind = "organization" | "project";

/**
 * Which settings menu a path belongs to, where the sidebar shows it
 * instead of the navigation: the organization's (its settings and the
 * account) or a project's.
 */
export function settingsOf(pathname: string, org: string): SettingsKind | undefined {
  const [, first, second, third] = pathname.split("/");
  if (first !== org) return undefined;
  if (second === "settings" || second === "account") return "organization";
  if (second && third === "settings") return "project";
  return undefined;
}

/** The sidebar's content inside settings: a way back titled Settings, then the menu's pages. */
export function SettingsMenu({
  kind,
  org,
  project,
  back,
}: {
  kind: SettingsKind;
  org: string;
  project?: string;
  back: string;
}) {
  const groups = kind === "project" ? PROJECT_SETTINGS : ORG_SETTINGS;
  return (
    <>
      <SidebarGroup className="pb-1">
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton asChild tooltip="Back from settings" className="h-9 font-medium">
              <Link to={back}>
                <ArrowLeft />
                <span>
                  <span className="sr-only">Back from </span>Settings
                </span>
              </Link>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarGroup>
      {groups.map((group) => (
        <SidebarGroup key={group.label} className="py-1">
          <SidebarGroupLabel>{group.label}</SidebarGroupLabel>
          <SidebarGroupContent>
            <SidebarMenu>
              {group.items.map((item) => (
                <SidebarMenuItem key={item.to}>
                  <SidebarMenuButton asChild tooltip={item.label} className="h-9">
                    <Link
                      to={item.to}
                      params={{ org, project }}
                      activeOptions={{ exact: item.exact }}
                      activeProps={{ "data-active": true }}
                    >
                      <item.icon />
                      <span>{item.label}</span>
                    </Link>
                  </SidebarMenuButton>
                </SidebarMenuItem>
              ))}
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
      ))}
    </>
  );
}
