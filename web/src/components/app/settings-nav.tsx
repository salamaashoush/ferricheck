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
  Lock,
  MapPin,
  ScrollText,
  Settings,
  User,
  Users,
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

export const SETTINGS_GROUPS: { label: string; items: SettingsItem[] }[] = [
  {
    label: "Organization",
    items: [
      { to: "/$org/settings", label: "General", icon: Settings, exact: true },
      { to: "/$org/settings/members", label: "Members", icon: Users },
      { to: "/$org/settings/usage", label: "Usage", icon: BarChart3 },
      { to: "/$org/settings/audit", label: "Audit log", icon: ScrollText },
    ],
  },
  {
    label: "Monitoring",
    items: [
      { to: "/$org/settings/alerts", label: "Alerts", icon: Bell },
      { to: "/$org/settings/locations", label: "Locations", icon: MapPin },
      { to: "/$org/settings/tunnels", label: "Tunnels", icon: Cable },
      { to: "/$org/settings/observability", label: "Observability", icon: Activity },
      { to: "/$org/settings/data", label: "Data", icon: Database },
    ],
  },
  {
    label: "Configuration",
    items: [
      { to: "/$org/settings/variables", label: "Variables", icon: Braces },
      { to: "/$org/settings/secrets", label: "Secrets", icon: Lock },
      { to: "/$org/settings/browser-files", label: "Browser files", icon: FileJson },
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

/** Whether a path belongs to settings, where the sidebar shows the settings menu instead. */
export function inSettings(pathname: string, org: string) {
  return pathname.startsWith(`/${org}/settings`) || pathname.startsWith(`/${org}/account`);
}

/** The sidebar's content inside settings: a way back titled Settings, then every settings page. */
export function SettingsMenu({ org, back }: { org: string; back: string }) {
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
      {SETTINGS_GROUPS.map((group) => (
        <SidebarGroup key={group.label} className="py-1">
          <SidebarGroupLabel>{group.label}</SidebarGroupLabel>
          <SidebarGroupContent>
            <SidebarMenu>
              {group.items.map((item) => (
                <SidebarMenuItem key={item.to}>
                  <SidebarMenuButton asChild tooltip={item.label} className="h-9">
                    <Link
                      to={item.to}
                      params={{ org }}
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
