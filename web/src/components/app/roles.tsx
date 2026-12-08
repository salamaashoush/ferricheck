import { useQuery } from "@tanstack/react-query";
import type { Schemas } from "#/api/client";
import { rolesQuery } from "#/api/queries";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectSeparator,
  SelectTrigger,
  SelectValue,
} from "#/components/ui/select";

export type Role = Schemas["Role"];
export type ProjectRole = Schemas["ProjectRole"];
export type CustomRole = Schemas["CustomRoleView"];
export type OrgAction = Schemas["OrgAction"];
export type OrgActionOption = OrgAction | "ai.manage";
export type ProjectAction = Schemas["ProjectAction"];

/**
 * A role as a picker holds it: a built-in role's name, or `custom:` and a
 * custom role's id.
 */
export type RoleChoice = string;

export const ORG_ROLES: { value: Role; text: string; description: string }[] = [
  {
    value: "owner",
    text: "Owner",
    description: "Billing, owners and deleting the organization, besides an admin's work.",
  },
  { value: "admin", text: "Admin", description: "Every setting, and admin of every project." },
  { value: "member", text: "Member", description: "Works in every project its default access opens to members." },
  { value: "viewer", text: "Viewer", description: "Reads every project open to the organization, changes nothing." },
  { value: "guest", text: "Guest", description: "Reaches only the projects they are added to." },
];

export const PROJECT_ROLES: { value: ProjectRole; text: string; description: string }[] = [
  { value: "admin", text: "Admin", description: "Settings, access, values and tunnels, besides a member's work." },
  { value: "member", text: "Member", description: "Checks, suites, sessions and incidents." },
  { value: "viewer", text: "Viewer", description: "Reads everything, changes nothing." },
];

export const choiceOf = (role: string, customRoleId?: string | null): RoleChoice =>
  customRoleId ? `custom:${customRoleId}` : role;

/** What a request body names for a choice. */
export function bodyOf(choice: RoleChoice): { role?: Role; customRoleId?: string } {
  return choice.startsWith("custom:") ? { customRoleId: choice.slice(7) } : { role: choice as Role };
}

/** A project membership's role and custom role for a choice. */
export function grantOf(choice: RoleChoice): { role: ProjectRole; customRoleId?: string } {
  return choice.startsWith("custom:")
    ? { role: "viewer", customRoleId: choice.slice(7) }
    : { role: choice as ProjectRole };
}

export function roleText(choice: RoleChoice, custom: CustomRole[]): string {
  if (choice.startsWith("custom:")) {
    return custom.find((role) => role.id === choice.slice(7))?.name ?? "Custom role";
  }
  return ORG_ROLES.find((role) => role.value === choice)?.text ?? choice;
}

export function roleDescription(choice: RoleChoice, custom: CustomRole[]): string | undefined {
  if (choice.startsWith("custom:")) {
    return custom.find((role) => role.id === choice.slice(7))?.description || undefined;
  }
  return ORG_ROLES.find((role) => role.value === choice)?.description;
}

/**
 * The organization's custom roles, for pickers; none for someone who may
 * not read them.
 */
export function useCustomRoles(org: string): CustomRole[] {
  const roles = useQuery({ ...rolesQuery(org), retry: false });
  return roles.data ?? [];
}

/** A built-in or custom role, in one list with the custom roles apart. */
export function RolePicker({
  value,
  onChange,
  builtIn,
  custom,
  label,
  size,
  className,
}: {
  value: RoleChoice;
  onChange: (value: RoleChoice) => void;
  builtIn: { value: string; text: string }[];
  custom: CustomRole[];
  label: string;
  size?: "sm" | "default";
  className?: string;
}) {
  return (
    <Select value={value} onValueChange={onChange}>
      <SelectTrigger size={size} aria-label={label} className={className}>
        <SelectValue>{roleText(value, custom)}</SelectValue>
      </SelectTrigger>
      <SelectContent>
        {builtIn.map((role) => (
          <SelectItem key={role.value} value={role.value}>
            {role.text}
          </SelectItem>
        ))}
        {custom.length > 0 && (
          <>
            <SelectSeparator />
            <SelectGroup>
              <SelectLabel>Custom roles</SelectLabel>
              {custom.map((role) => (
                <SelectItem key={role.id} value={`custom:${role.id}`}>
                  {role.name}
                </SelectItem>
              ))}
            </SelectGroup>
          </>
        )}
      </SelectContent>
    </Select>
  );
}

/** What each action lets a role do, as the role editor lists them. */
export const ORG_ACTIONS: { value: OrgActionOption; text: string; description: string }[] = [
  { value: "projects.create", text: "Create projects", description: "Make a project and become its admin." },
  {
    value: "organization.edit",
    text: "Organization settings",
    description: "Name, address, two-factor policy, data controls and observability.",
  },
  {
    value: "members.manage",
    text: "Members and roles",
    description: "Invite people, change their roles, remove them, and define custom roles.",
  },
  { value: "keys.manage", text: "API keys", description: "Make and revoke the organization's API keys." },
  { value: "agents.manage", text: "Connected agents", description: "Every member's agents and the agent policy." },
  {
    value: "network.manage",
    text: "Network allowlist",
    description: "The addresses the organization is reached from.",
  },
  {
    value: "ai.manage",
    text: "AI provider",
    description: "Configure the organization's AI provider and credentials.",
  },
  { value: "billing.manage", text: "Billing", description: "Plan, payment and spend limit." },
  { value: "locations.manage", text: "Locations", description: "Private locations and their runners." },
  { value: "values.edit", text: "Organization variables", description: "Variables and secrets every project reads." },
  { value: "alerts.read", text: "Read alerting", description: "Channels, escalation policies and deliveries." },
  { value: "channels.edit", text: "Alert channels", description: "Channels, and replaying what they sent." },
  {
    value: "alerts.edit",
    text: "Organization alerting",
    description: "Routes and maintenance windows covering every project, and escalation policies.",
  },
  { value: "status_pages.edit", text: "Status pages", description: "Create, lay out and delete status pages." },
  { value: "status_reports.post", text: "Status reports", description: "Write, update and resolve status reports." },
  { value: "audit.read", text: "Audit log", description: "Read and export the organization's audit log." },
  {
    value: "audit_destinations.manage",
    text: "Audit destinations",
    description: "Where the audit log is delivered: buckets and Splunk.",
  },
];

/** Organization actions available in the custom role picker; hides commercial billing when plans are off. */
export function orgActionsFor(plans: boolean): { value: OrgActionOption; text: string; description: string }[] {
  return plans ? ORG_ACTIONS : ORG_ACTIONS.filter((action) => action.value !== "billing.manage");
}

export const PROJECT_ACTIONS: { value: ProjectAction; text: string; description: string }[] = [
  {
    value: "checks.edit",
    text: "Edit checks",
    description: "Create, change, mute and delete checks; deploy; test definitions.",
  },
  { value: "checks.run", text: "Run checks", description: "Run checks now and cancel their jobs." },
  {
    value: "incidents.respond",
    text: "Respond to incidents",
    description: "Open, acknowledge, resolve and comment; diagnose runs.",
  },
  { value: "suites.run", text: "Run suites", description: "Start, rerun and cancel suite runs." },
  { value: "sessions.run", text: "Browser sessions", description: "Open and drive browser sessions." },
  {
    value: "visual.review",
    text: "Review screenshots",
    description: "Approve and reject screenshots; merge baselines.",
  },
  {
    value: "share_links.manage",
    text: "Share links",
    description: "Share runs and incidents outside the organization.",
  },
  {
    value: "values.edit",
    text: "Project variables",
    description: "Environments, variables, secrets and browser files.",
  },
  { value: "tunnels.edit", text: "Tunnels", description: "Create, change and delete tunnels and their keys." },
  {
    value: "alerts.edit",
    text: "Project alerting",
    description: "The project's alert routes and maintenance windows.",
  },
  {
    value: "project.edit",
    text: "Project settings",
    description: "Name, default access, visual settings and CI trust.",
  },
  { value: "project.archive", text: "Archive the project", description: "Archive it, and bring it back." },
  { value: "access.edit", text: "Project access", description: "Who reaches the project, and keys for it alone." },
  { value: "project.delete", text: "Delete the project", description: "Delete it, with 30 days to restore." },
  { value: "audit.read", text: "Project audit log", description: "Read the entries about the project." },
];
