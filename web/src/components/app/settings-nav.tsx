import { Link, useLocation } from "@tanstack/react-router";
import {
  Activity,
  BellRing,
  Bot,
  CreditCard,
  Database,
  Fingerprint,
  KeyRound,
  ScrollText,
  Settings,
  ShieldCheck,
  Sparkles,
  UserRound,
  Users,
  Workflow,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { cn } from "cn";
import { useGateRights } from "#/hooks/use-rights";
import { useServerMeta } from "#/lib/meta";
import { ACCOUNT_SETTINGS, accountPath, allowed, settingsGroups, settingsPath } from "#/lib/navigation";
import type { SettingsGroup, SettingsItem, SettingsKind } from "#/lib/navigation";

const ICONS: Record<SettingsKind, Record<string, LucideIcon>> = {
  organization: {
    general: Settings,
    members: Users,
    ai: Sparkles,
    billing: CreditCard,
    audit: ScrollText,
    observability: Activity,
    data: Database,
    "api-keys": KeyRound,
    agents: Bot,
    sso: Fingerprint,
  },
  project: {
    general: Settings,
    access: ShieldCheck,
    agent: Sparkles,
    audit: ScrollText,
    ci: Workflow,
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
  return (
    <Menu
      kind={kind}
      title={kind === "project" ? "Project settings" : "Organization settings"}
      groups={groups}
      base={settingsPath({ path: "" }, org, project)}
      pathOf={(item) => settingsPath(item, org, project)}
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
}: {
  kind: SettingsKind;
  title: string;
  groups: readonly SettingsGroup[];
  base: string;
  pathOf: (item: SettingsItem) => string;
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
