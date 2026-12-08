import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { KeyRound, Trash2, UserPlus, Users } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, meQuery, orgQuery, projectAccessQuery } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import { DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { InlineSelect } from "#/components/app/inline-select";
import { PROJECT_ROLES, projectRoleText } from "#/components/app/project-grants";
import { RolePicker, choiceOf, grantOf, roleDescription, useCustomRoles } from "#/components/app/roles";
import type { CustomRole, RoleChoice } from "#/components/app/roles";
import { RadioCards } from "#/components/app/radio-cards";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { SegmentedControl } from "#/components/app/toolbar";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Project = Schemas["Project"];
type Access = Schemas["ProjectMembers"];
type DefaultAccess = Schemas["DefaultAccess"];

const ORG_ROLES: Record<Schemas["Role"], string> = {
  owner: "Organization owner",
  admin: "Organization admin",
  member: "Organization member",
  viewer: "Organization viewer",
  guest: "Guest",
};

/** Why a principal holds its role here, in the words the Access card uses. */
function why(source: Schemas["AccessSource"] | null | undefined, guest: boolean): string {
  switch (source?.kind) {
    case "organization":
      return ORG_ROLES[source.role];
    case "membership":
      return guest ? "Guest, member here" : "Member here";
    case "group":
      return `Through group ${source.name}`;
    case "defaultAccess":
      return "Default access";
    default:
      return "No access";
  }
}

/** The roles a membership may hold: the built-in ones, then the organization's own. */
const roleOptions = (custom: CustomRole[]) => [
  ...PROJECT_ROLES.map((r) => ({ value: r.value as string, label: r.text })),
  ...custom.map((role) => ({ value: `custom:${role.id}`, label: role.name })),
];

/** A membership's role as people read it. */
function membershipText(membership: Schemas["Membership"], custom: CustomRole[]): string {
  return membership.customRoleId
    ? (custom.find((role) => role.id === membership.customRoleId)?.name ?? "Custom role")
    : projectRoleText(membership.role);
}

/**
 * Who reaches a project, in what role and why: its default access, then
 * the people and groups, then the API keys. The project's admins change
 * all three; everyone else reads them.
 */
export function ProjectAccessCards({ org, project }: { org: string; project: Project }) {
  const { data: access } = useSuspenseQuery(projectAccessQuery(org, project.id));
  const managing = project.can.includes("access.edit");
  const custom = useCustomRoles(org);
  return (
    <>
      <DefaultAccessCard org={org} project={project} access={access} />
      <PeopleCard org={org} project={project} access={access} managing={managing} custom={custom} />
      {managing && <KeysCard org={org} project={project} access={access} custom={custom} />}
    </>
  );
}

function useMembership(org: string, project: Project) {
  const invalidates = [
    [...keys.org(org), "projects"],
    [...keys.org(org), "members"],
  ];
  const change = useAction(
    (body: Schemas["MemberInput"]) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/members", {
          params: { path: { org, project: project.id } },
          body,
        }),
      ),
    { success: "Access changed", invalidates },
  );
  const remove = useAction(
    (member: string) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/members/{member}", {
          params: { path: { org, project: project.id, member } },
        }),
      ),
    { success: "Membership removed", invalidates },
  );
  return { change, remove };
}

function DefaultAccessCard({ org, project, access }: { org: string; project: Project; access: Access }) {
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const editable = project.can.includes("project.edit");
  const { draft, setDraft, dirty, commit } = useDraft(access.defaultAccess);
  const save = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}", {
          params: { path: { org, project: project.id } },
          body: { defaultAccess: draft },
        }),
      ),
    {
      success: "Default access saved",
      invalidates: [[...keys.org(org), "projects"]],
      inline: true,
      onSuccess: (saved) => commit(saved.defaultAccess),
    },
  );
  return (
    <SettingsCard
      id="default-access"
      title="Default access"
      description={`What everyone in ${organization.name} gets here unless given more. Organization viewers get viewer at most; guests get nothing.`}
      readOnly={!editable}
      hint={editable ? undefined : "Only this project's admins can change this."}
      save={editable ? { dirty, pending: save.isPending, onSave: () => save.mutate(undefined) } : undefined}
      error={save.error}
      errorTitle="Default access not saved"
    >
      <RadioCards<DefaultAccess>
        legend="Default access"
        hideLegend
        name="default-access"
        value={draft}
        onValueChange={setDraft}
        columns={2}
        disabled={!editable || save.isPending}
        options={[
          { value: "member", title: "Members", description: "Everyone works here: checks, suites, incidents." },
          { value: "viewer", title: "Viewers", description: "Everyone reads; only people added change anything." },
          { value: "admin", title: "Admins", description: "Everyone also manages settings, values and access." },
          { value: "none", title: "Only people added", description: "Nobody else sees the project at all." },
        ]}
      />
    </SettingsCard>
  );
}

type Row =
  | { kind: "person"; id: string; person: Schemas["PersonAccess"] }
  | { kind: "group"; id: string; group: Schemas["GroupAccess"] };

function PeopleCard({
  org,
  project,
  access,
  managing,
  custom,
}: {
  org: string;
  project: Project;
  access: Access;
  managing: boolean;
  custom: CustomRole[];
}) {
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: me } = useSuspenseQuery(meQuery);
  const { change, remove } = useMembership(org, project);
  // Nobody changes or removes their own membership here: doing so could take
  // away the access they manage the project with.
  const own = (row: Row) => row.kind === "person" && row.person.userId === me.user.id;
  const [adding, setAdding] = useState(false);
  const reached = access.people.filter((p) => p.role || p.membership);
  const rows: Row[] = [
    ...reached.map((person) => ({ kind: "person" as const, id: person.userId, person })),
    ...access.groups.map((group) => ({ kind: "group" as const, id: group.name, group })),
  ];
  const everyone =
    access.defaultAccess === "none"
      ? `Nobody else in ${organization.name} reaches it.`
      : `Everyone else in ${organization.name}: ${projectRoleText(access.defaultAccess)}.`;
  const people = `${reached.length} ${reached.length === 1 ? "person" : "people"}`;
  const groups =
    access.groups.length > 0 ? ` and ${access.groups.length} ${access.groups.length === 1 ? "group" : "groups"}` : "";
  return (
    <>
      <SettingsCard
        id="people"
        title="People and groups"
        description="Who reaches the project and their role here. A membership raises what the organization role or default access gives, never lowers it."
        headerActions={
          managing && (
            <Button size="sm" onClick={() => setAdding(true)}>
              <UserPlus /> Add people
            </Button>
          )
        }
        hint={`${people}${groups}. ${everyone}`}
        list={
          <DataTable
            bare
            label="People and groups"
            rows={rows}
            rowKey={(row) => `${row.kind}-${row.id}`}
            empty={
              <EmptyState
                icon={Users}
                variant="inline"
                title="Nobody reaches this project yet."
                description="Add people or a group, or open it with default access."
              />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (row) =>
                  row.kind === "person" ? (
                    <span className="flex min-w-0 items-baseline gap-2">
                      <span className="truncate font-medium">{row.person.name}</span>
                      <span className="hidden truncate text-muted-foreground lg:inline">{row.person.email}</span>
                    </span>
                  ) : (
                    <span className="flex min-w-0 items-baseline gap-2">
                      <span className="truncate font-mono type-meta">{row.group.name}</span>
                      <span className="shrink-0 text-muted-foreground">
                        {row.group.people} {row.group.people === 1 ? "person" : "people"}
                      </span>
                    </span>
                  ),
              },
              {
                id: "role",
                header: "Role here",
                width: "w-32",
                cell: (row) => {
                  const role = row.kind === "person" ? row.person.role : row.group.membership.role;
                  return <span>{role ? projectRoleText(role) : "None"}</span>;
                },
              },
              {
                id: "why",
                header: "Why",
                hideBelow: "md",
                width: "w-56",
                cell: (row) => (
                  <span className="truncate text-muted-foreground">
                    {row.kind === "person"
                      ? why(row.person.source, row.person.orgRole === "guest")
                      : "Identity-provider group"}
                  </span>
                ),
              },
              {
                id: "membership",
                header: "Membership",
                width: "w-32",
                cell: (row) => {
                  const membership = row.kind === "person" ? row.person.membership : row.group.membership;
                  if (!membership) return <span className="text-faint">None</span>;
                  const subject = row.kind === "person" ? row.person.name : row.group.name;
                  if (!managing || own(row))
                    return <span className="text-muted-foreground">{membershipText(membership, custom)}</span>;
                  return (
                    <InlineSelect
                      label={`Membership of ${subject}`}
                      value={choiceOf(membership.role, membership.customRoleId)}
                      options={roleOptions(custom)}
                      pending={change.isPending}
                      onChange={(choice) =>
                        change.mutate(
                          row.kind === "person"
                            ? { userId: row.person.userId, ...grantOf(choice) }
                            : { groupName: row.group.name, ...grantOf(choice) },
                        )
                      }
                    />
                  );
                },
              },
              ...(managing
                ? [
                    {
                      id: "remove",
                      header: <span className="sr-only">Remove</span>,
                      width: "w-10",
                      cell: (row: Row) => {
                        const membership = row.kind === "person" ? row.person.membership : row.group.membership;
                        const subject = row.kind === "person" ? row.person.name : row.group.name;
                        return (
                          membership &&
                          !own(row) && (
                            <Button
                              variant="ghost"
                              size="icon-sm"
                              aria-label={`Remove ${subject}'s membership`}
                              onClick={() => remove.mutate(membership.id)}
                            >
                              <Trash2 />
                            </Button>
                          )
                        );
                      },
                    },
                  ]
                : []),
            ]}
          />
        }
      />
      {managing && (
        <AddPeopleDialog
          org={org}
          project={project}
          access={access}
          custom={custom}
          open={adding}
          onOpenChange={setAdding}
        />
      )}
    </>
  );
}

function AddPeopleDialog({
  org,
  project,
  access,
  custom,
  open,
  onOpenChange,
}: {
  org: string;
  project: Project;
  access: Access;
  custom: CustomRole[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [kind, setKind] = useState<"person" | "group">("person");
  const [person, setPerson] = useState("");
  const [group, setGroup] = useState("");
  const [role, setRole] = useState<RoleChoice>("member");
  const candidates = access.people.filter((p) => !p.membership && !p.suspended);
  const add = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/members", {
          params: { path: { org, project: project.id } },
          body:
            kind === "person" ? { userId: person, ...grantOf(role) } : { groupName: group.trim(), ...grantOf(role) },
        }),
      ),
    {
      success: "Access given",
      invalidates: [
        [...keys.org(org), "projects"],
        [...keys.org(org), "members"],
      ],
      inline: true,
    },
  );
  const reset = () => {
    setKind("person");
    setPerson("");
    setGroup("");
    setRole("member");
  };
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) reset();
      }}
      title={`Add people to ${project.name}`}
      description="Give someone already in the organization, or an identity-provider group, a role in this project. Inviting someone new is for organization admins."
      submitLabel="Give access"
      errorTitle="Access not given"
      submitDisabled={kind === "person" ? !person : !group.trim()}
      onSubmit={() => add.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel>Who</FieldLabel>
        <SegmentedControl
          label="Who"
          value={kind}
          onChange={setKind}
          items={[
            { value: "person", label: "A person" },
            { value: "group", label: "A group" },
          ]}
        />
      </Field>
      {kind === "person" ? (
        <Field>
          <FieldLabel>Person</FieldLabel>
          <DialogField name="userId">
            {(error) => (
              <Select value={person} onValueChange={setPerson}>
                <SelectTrigger aria-label="Person" aria-invalid={Boolean(error) || undefined}>
                  <SelectValue placeholder="Pick someone in the organization" />
                </SelectTrigger>
                <SelectContent>
                  {candidates.map((p) => (
                    <SelectItem key={p.userId} value={p.userId}>
                      {p.name} <span className="text-muted-foreground">{p.email}</span>
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
          </DialogField>
        </Field>
      ) : (
        <Field>
          <FieldLabel htmlFor="access-group">Group</FieldLabel>
          <DialogField
            name="groupName"
            description={
              access.knownGroups.length > 0
                ? `As the provider names it, such as ${access.knownGroups.slice(0, 3).join(", ")}.`
                : "As the identity provider names it in the groups claim or SCIM."
            }
          >
            {(error) => (
              <Input
                id="access-group"
                list="access-known-groups"
                className="font-mono"
                autoComplete="off"
                spellCheck={false}
                placeholder="storefront-devs"
                aria-invalid={Boolean(error) || undefined}
                value={group}
                onChange={(e) => setGroup(e.target.value)}
              />
            )}
          </DialogField>
          <datalist id="access-known-groups">
            {access.knownGroups.map((name) => (
              <option key={name} value={name} aria-label={name} />
            ))}
          </datalist>
        </Field>
      )}
      <RoleField role={role} onChange={setRole} custom={custom} />
    </FormDialog>
  );
}

function RoleField({
  role,
  onChange,
  custom,
}: {
  role: RoleChoice;
  onChange: (role: RoleChoice) => void;
  custom: CustomRole[];
}) {
  return (
    <Field>
      <FieldLabel>Role here</FieldLabel>
      <RolePicker value={role} onChange={onChange} builtIn={PROJECT_ROLES} custom={custom} label="Role here" />
      <FieldDescription>
        {PROJECT_ROLES.find((r) => r.value === role)?.description ?? roleDescription(role, custom)}
      </FieldDescription>
    </Field>
  );
}

function KeysCard({
  org,
  project,
  access,
  custom,
}: {
  org: string;
  project: Project;
  access: Access;
  custom: CustomRole[];
}) {
  const { change, remove } = useMembership(org, project);
  const [creating, setCreating] = useState(false);
  const reaching = access.keys.filter((k) => k.role || k.membership);
  return (
    <>
      <SettingsCard
        id="keys"
        title="API keys"
        description="Keys that reach this project and their role here. A key made here is a guest of the organization holding this project alone."
        headerActions={
          <Button size="sm" variant="outline" onClick={() => setCreating(true)}>
            <KeyRound /> New key
          </Button>
        }
        hint={`${reaching.length} ${reaching.length === 1 ? "key" : "keys"}. Revoke keys under organization settings, API keys.`}
        list={
          <DataTable
            bare
            label="API keys"
            rows={reaching}
            rowKey={(k) => k.keyId}
            empty={
              <EmptyState
                icon={KeyRound}
                variant="inline"
                title="No key reaches this project."
                description="Make one for CI that deploys or runs suites here."
              />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (k) => (
                  <span className="flex min-w-0 items-baseline gap-2">
                    <span className="truncate font-medium">{k.name}</span>
                    <span className="hidden font-mono type-meta text-faint sm:inline">{k.prefix}…</span>
                  </span>
                ),
              },
              {
                id: "role",
                header: "Role here",
                width: "w-32",
                cell: (k) => <span>{k.role ? projectRoleText(k.role) : "None"}</span>,
              },
              {
                id: "why",
                header: "Why",
                hideBelow: "md",
                width: "w-56",
                cell: (k) => (
                  <span className="truncate text-muted-foreground">
                    {k.source?.kind === "organization"
                      ? `${projectRoleText("admin")} key of the organization`
                      : k.orgRole === "guest" && k.source?.kind === "membership"
                        ? "This project only"
                        : why(k.source, k.orgRole === "guest")}
                  </span>
                ),
              },
              {
                id: "membership",
                header: "Membership",
                width: "w-32",
                cell: (k) =>
                  k.membership ? (
                    <InlineSelect
                      label={`Membership of ${k.name}`}
                      value={choiceOf(k.membership.role, k.membership.customRoleId)}
                      options={roleOptions(custom)}
                      pending={change.isPending}
                      onChange={(choice) => change.mutate({ keyId: k.keyId, ...grantOf(choice) })}
                    />
                  ) : (
                    <span className="text-faint">None</span>
                  ),
              },
              {
                id: "used",
                header: "Last used",
                align: "end",
                hideBelow: "lg",
                cell: (k) =>
                  k.lastUsedAt ? (
                    <Timestamp iso={k.lastUsedAt} className="text-muted-foreground" />
                  ) : (
                    <span className="text-faint">Never</span>
                  ),
              },
              {
                id: "remove",
                header: <span className="sr-only">Remove</span>,
                width: "w-10",
                cell: (k) =>
                  k.membership && (
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      aria-label={`Remove ${k.name}'s membership`}
                      onClick={() => k.membership && remove.mutate(k.membership.id)}
                    >
                      <Trash2 />
                    </Button>
                  ),
              },
            ]}
          />
        }
      />
      <NewKeyDialog org={org} project={project} custom={custom} open={creating} onOpenChange={setCreating} />
    </>
  );
}

function NewKeyDialog({
  org,
  project,
  custom,
  open,
  onOpenChange,
}: {
  org: string;
  project: Project;
  custom: CustomRole[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const [name, setName] = useState("");
  const [role, setRole] = useState<RoleChoice>("member");
  const [token, setToken] = useState<string>();
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setRole("member");
          setToken(undefined);
        }
      }}
      title={token ? "Copy your new key" : `New key for ${project.name}`}
      description={
        token
          ? "Store it where the CI job, script or agent can read it."
          : "It reaches this project alone, with the role picked here, and no organization settings."
      }
      submitLabel="Create key"
      errorTitle="Key not created"
      submitDisabled={!name.trim()}
      onSubmit={async () => {
        const created = await unwrap(
          api.POST("/api/v1/orgs/{org}/projects/{project}/api-keys", {
            params: { path: { org, project: project.id } },
            body: { name: name.trim(), ...grantOf(role), expiresAt: null },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "projects"] });
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "api-keys"] });
        setToken(created.token);
        return KEEP_OPEN;
      }}
      result={token && <SecretReveal title="Your new key" value={token} />}
    >
      <Field>
        <FieldLabel htmlFor="project-key-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="project-key-name"
              placeholder="GitHub Actions"
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          )}
        </DialogField>
      </Field>
      <RoleField role={role} onChange={setRole} custom={custom} />
    </FormDialog>
  );
}
