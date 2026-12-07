import { Link, useLocation } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  ArrowRight,
  BellRing,
  Bot,
  Building2,
  CreditCard,
  Database,
  Fingerprint,
  FolderKanban,
  Globe,
  KeyRound,
  Link2,
  ScrollText,
  Settings,
  ShieldCheck,
  Sparkles,
  UserCog,
  UserRound,
  Users,
  Webhook,
  Workflow,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { projectsQuery } from "#/api/queries";
import { recentProjects } from "#/components/app/nav";
import { useGateRights } from "#/hooks/use-rights";
import { useServerMeta } from "#/lib/meta";
import { ACCOUNT_SETTINGS, accountPath, allowed, settingsGroups, settingsPath } from "#/lib/navigation";
import type { SettingsGroup, SettingsItem, SettingsKind } from "#/lib/navigation";

const ICONS: Record<SettingsKind, Record<string, LucideIcon>> = {
  organization: {
    general: Settings,
    members: Users,
    roles: UserCog,
    ai: Sparkles,
    billing: CreditCard,
    audit: ScrollText,
    "audit-destinations": Webhook,
    observability: Activity,
    data: Database,
    "api-keys": KeyRound,
    agents: Bot,
    sso: Fingerprint,
    network: Globe,
  },
  project: {
    general: Settings,
    access: ShieldCheck,
    agent: Sparkles,
    audit: ScrollText,
    "bot-auth": KeyRound,
    ci: Workflow,
    "share-links": Link2,
  },
  account: {
    profile: UserRound,
    security: ShieldCheck,
    paging: BellRing,
    agents: Bot,
  },
};

export function settingsIcon(kind: SettingsKind, key: string): LucideIcon {
  return ICONS[kind][key] ?? Settings;
}

/** The settings pages of `kind` the caller may read, in their groups. */
export function useSettingsGroups(kind: SettingsKind, org: string, project?: string) {
  const rights = useGateRights(org, project);
  const meta = useServerMeta();
  const showBilling = meta.billing || meta.plans;
  return settingsGroups(kind)
    .map((group) => ({
      ...group,
      items: group.items.filter((item) => allowed(item.gate, rights) && (!item.billing || showBilling)),
    }))
    .filter((group) => group.items.length > 0);
}

/** The settings item `pathname` is on: its own page or one below it. */
function current(items: SettingsItem[], pathname: string, base: string) {
  const rest = pathname.slice(base.length).replace(/^\/+/, "").split("/")[0] ?? "";
  return items.find((item) => item.path === rest);
}

/**
 * A settings page's own menu, in the content beside the settings column:
 * headed with whose settings these are, grouped at `lg`, a row that
 * scrolls sideways below it.
 */
export function SettingsMenu({
  kind,
  org,
  project,
}: {
  kind: Exclude<SettingsKind, "account">;
  org: string;
  project?: string;
}) {
  const groups = useSettingsGroups(kind, org, project);
  const { data: projects } = useQuery({ ...projectsQuery(org), enabled: kind === "organization" });
  const targetProject =
    kind === "organization" && projects
      ? (recentProjects(projects)[0] ?? projects.find((candidate) => !candidate.archivedAt))
      : undefined;
  const switcherClass =
    "mb-3 inline-flex items-center justify-between gap-2 rounded-md border bg-sunken/60 px-2.5 py-1.5 type-meta text-muted-foreground transition-colors hover:border-border-strong hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none lg:flex lg:w-full";
  const switcher =
    kind === "project" ? (
      <Link to="/$org/settings" params={{ org }} className={switcherClass}>
        <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
          <Building2 className="size-3.5 shrink-0" aria-hidden />
          Organization settings
        </span>
        <ArrowRight className="size-3.5 shrink-0 text-faint" aria-hidden />
      </Link>
    ) : targetProject ? (
      <Link
        to="/$org/$project/settings"
        params={{ org, project: targetProject.slug }}
        title={`Open ${targetProject.name} settings`}
        className={switcherClass}
      >
        <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
          <FolderKanban className="size-3.5 shrink-0" aria-hidden />
          Project settings
        </span>
        <ArrowRight className="size-3.5 shrink-0 text-faint" aria-hidden />
      </Link>
    ) : null;
  return (
    <Menu
      kind={kind}
      title={kind === "project" ? "Project settings" : "Organization settings"}
      groups={groups}
      base={settingsPath({ path: "" }, org, project)}
      pathOf={(item) => settingsPath(item, org, project)}
      switcher={switcher}
    />
  );
}

/** The account's own menu: the same for everyone, so nothing is gated. */
export function AccountMenu() {
  return (
    <Menu kind="account" title="Account settings" groups={ACCOUNT_SETTINGS} base="/account" pathOf={accountPath} />
  );
}

function Menu({
  kind,
  title,
  groups,
  base,
  pathOf,
  switcher,
}: {
  kind: SettingsKind;
  title: string;
  groups: readonly SettingsGroup[];
  base: string;
  pathOf: (item: SettingsItem) => string;
  switcher?: ReactNode;
}) {
  const pathname = useLocation({ select: (location) => location.pathname });
  const active = current(
    groups.flatMap((group) => group.items),
    pathname,
    base,
  );
  return (
    <nav aria-label={title}>
      <p className="mb-2 hidden type-label text-muted-foreground lg:block">{title}</p>
      {switcher}
      <div className="-mx-1 flex gap-1 overflow-x-auto px-1 pb-1 lg:mx-0 lg:flex-col lg:gap-4 lg:overflow-visible lg:px-0">
        {groups.map((group) => (
          <div key={group.label} className="flex shrink-0 gap-1 lg:flex-col lg:gap-0.5">
            <p className="hidden px-2 pb-1 type-label text-faint lg:block">{group.label}</p>
            {group.items.map((item) => {
              const Icon = settingsIcon(kind, item.key);
              const on = item === active;
              return (
                <Link
                  key={item.key}
                  to={pathOf(item)}
                  aria-current={on ? "page" : undefined}
                  activeOptions={{ exact: true }}
                  className={cn(
                    "flex h-8 shrink-0 items-center gap-2 rounded-md px-2 whitespace-nowrap text-muted-foreground transition-colors hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none [&_svg]:size-4 [&_svg]:shrink-0",
                    on && "bg-accent font-medium text-foreground",
                  )}
                >
                  <Icon aria-hidden />
                  {item.label}
                </Link>
              );
            })}
          </div>
        ))}
      </div>
    </nav>
  );
}
