import { Link, useLocation, useNavigate } from "@tanstack/react-router";
import type { LinkProps } from "@tanstack/react-router";
import {
  Activity,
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
import type { ReactNode } from "react";
import { cn } from "cn";
import { Page } from "#/components/app/page";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from "#/components/ui/select";

type NavItem = { to: NonNullable<LinkProps["to"]>; label: string; icon: LucideIcon };

const GROUPS: { label: string; items: NavItem[] }[] = [
  {
    label: "Organization",
    items: [
      { to: "/$org/settings", label: "General", icon: Settings },
      { to: "/$org/settings/members", label: "Members", icon: Users },
      { to: "/$org/settings/alerts", label: "Alerts", icon: Bell },
      { to: "/$org/settings/locations", label: "Locations", icon: MapPin },
      { to: "/$org/settings/tunnels", label: "Tunnels", icon: Cable },
      { to: "/$org/settings/observability", label: "Observability", icon: Activity },
      { to: "/$org/settings/variables", label: "Variables", icon: Braces },
      { to: "/$org/settings/secrets", label: "Secrets", icon: Lock },
      { to: "/$org/settings/browser-files", label: "Browser files", icon: FileJson },
      { to: "/$org/settings/api-keys", label: "API keys", icon: KeyRound },
      { to: "/$org/settings/agents", label: "Connected agents", icon: Bot },
      { to: "/$org/settings/sso", label: "Single sign-on", icon: Fingerprint },
      { to: "/$org/settings/usage", label: "Usage", icon: BarChart3 },
      { to: "/$org/settings/data", label: "Data", icon: Database },
      { to: "/$org/settings/audit", label: "Audit log", icon: ScrollText },
    ],
  },
  { label: "You", items: [{ to: "/$org/account", label: "Account", icon: User }] },
];

/** Settings pages: their own navigation on the left, the page on the right. */
export function SettingsLayout({ org, children }: { org: string; children: ReactNode }) {
  const navigate = useNavigate();
  const pathname = useLocation({ select: (location) => location.pathname.replace(/\/$/, "") });
  const items = GROUPS.flatMap((group) => group.items);
  const current =
    items
      .filter((item) => {
        const path = item.to.replace("$org", org);
        return pathname === path || pathname.startsWith(`${path}/`);
      })
      .sort((a, b) => b.to.length - a.to.length)[0] ?? items[0];
  return (
    <Page>
      <div className="grid gap-6 md:grid-cols-[180px_minmax(0,1fr)] md:gap-10">
        <div className="md:hidden">
          <Select value={current.to} onValueChange={(to) => void navigate({ to, params: { org } })}>
            <SelectTrigger aria-label="Settings page" className="w-full">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {GROUPS.map((group) => (
                <SelectGroup key={group.label}>
                  <SelectLabel>{group.label}</SelectLabel>
                  {group.items.map((item) => (
                    <SelectItem key={item.to} value={item.to}>
                      {item.label}
                    </SelectItem>
                  ))}
                </SelectGroup>
              ))}
            </SelectContent>
          </Select>
        </div>
        <nav aria-label="Settings" className="hidden md:block">
          <div className="sticky top-18 flex flex-col gap-5">
            {GROUPS.map((group) => (
              <div key={group.label}>
                <div className="mb-1 px-2 type-label text-faint">{group.label}</div>
                <ul className="flex flex-col gap-px">
                  {group.items.map((item) => (
                    <li key={item.to}>
                      <Link
                        to={item.to}
                        params={{ org }}
                        aria-current={item === current ? "page" : undefined}
                        className={cn(
                          "flex h-8 items-center gap-2.5 rounded-md px-2 text-muted-foreground transition-colors hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none [&_svg]:size-4",
                          item === current && "bg-accent font-medium text-foreground",
                        )}
                      >
                        <item.icon aria-hidden />
                        {item.label}
                      </Link>
                    </li>
                  ))}
                </ul>
              </div>
            ))}
          </div>
        </nav>
        <div className="min-w-0">{children}</div>
      </div>
    </Page>
  );
}
