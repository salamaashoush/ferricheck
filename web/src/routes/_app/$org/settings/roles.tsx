import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Pencil, Plus, ShieldPlus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, orgQuery, rolesQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import { DocsLink } from "#/components/app/docs-link";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { RadioCards } from "#/components/app/radio-cards";
import { PROJECT_ACTIONS, PROJECT_ROLES, orgActionsFor } from "#/components/app/roles";
import type { CustomRole, OrgAction, OrgActionOption, ProjectAction } from "#/components/app/roles";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { useServerMeta } from "#/lib/meta";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_app/$org/settings/roles")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(rolesQuery(params.org)),
  staticData: { crumb: "Roles" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Roles,
});

const holderCount = (role: CustomRole) =>
  role.holders.members +
  role.holders.groups +
  role.holders.invitations +
  role.holders.keys +
  role.holders.projectMembers;

function holdersText(role: CustomRole): string {
  const parts = [
    [role.holders.members, "member", "members"],
    [role.holders.groups, "group", "groups"],
    [role.holders.invitations, "invitation", "invitations"],
    [role.holders.keys, "key", "keys"],
    [role.holders.projectMembers, "project membership", "project memberships"],
  ] as const;
  const named = parts
    .filter(([count]) => count > 0)
    .map(([count, one, many]) => `${count} ${count === 1 ? one : many}`);
  return named.length > 0 ? named.join(", ") : "Nobody";
}

function Roles() {
  const { org } = Route.useParams();
  const { data: roles } = useSuspenseQuery(rolesQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const managing = organization.can.includes("members.manage");
  const [editing, setEditing] = useState<CustomRole | "new" | undefined>();
  const [deleting, setDeleting] = useState<CustomRole>();
  return (
    <>
      <PageHeader
        title="Roles"
        description="Roles your organization defines from the actions the built-in roles are made of. Give one to members, groups, invitations, API keys and project memberships wherever a built-in role goes."
      />
      <SettingsCard
        id="roles"
        title="Custom roles"
        description="Each reads as a viewer or a guest and may take the actions it names. A change applies to everyone holding the role from their next request."
        headerActions={
          managing && (
            <Button size="sm" onClick={() => setEditing("new")}>
              <Plus /> New role
            </Button>
          )
        }
        hint={
          <>
            Nobody can make, change or give a role allowing more than they can do themselves.{" "}
            <DocsLink to="/docs/administer/custom-roles">How roles combine</DocsLink>
          </>
        }
        list={
          <DataTable
            bare
            label="Custom roles"
            rows={roles}
            rowKey={(role) => role.id}
            empty={
              <EmptyState
                icon={ShieldPlus}
                variant="inline"
                title="No custom roles yet."
                description="Make one for a responder who runs checks and answers incidents, or an auditor who reads the log."
              />
            }
            columns={[
              {
                id: "name",
                header: "Role",
                grow: true,
                cell: (role) => (
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate font-medium">{role.name}</span>
                    {role.description && <Truncate className="text-muted-foreground">{role.description}</Truncate>}
                  </span>
                ),
              },
              {
                id: "base",
                header: "Reads as",
                hideBelow: "md",
                width: "w-28",
                cell: (role) => (
                  <Badge variant="outline" className="font-normal">
                    {role.base === "guest" ? "Guest" : "Viewer"}
                  </Badge>
                ),
              },
              {
                id: "actions",
                header: "Actions",
                width: "w-28",
                cell: (role) => (
                  <span className="text-muted-foreground">{role.orgActions.length + role.projectActions.length}</span>
                ),
              },
              {
                id: "holders",
                header: "Held by",
                hideBelow: "lg",
                width: "w-56",
                cell: (role) => <Truncate className="text-muted-foreground">{holdersText(role)}</Truncate>,
              },
              ...(managing
                ? [
                    {
                      id: "edit",
                      header: <span className="sr-only">Edit</span>,
                      width: "w-20",
                      cell: (role: CustomRole) => (
                        <span className="flex justify-end gap-1">
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-label={`Edit ${role.name}`}
                            onClick={() => setEditing(role)}
                          >
                            <Pencil />
                          </Button>
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-label={`Delete ${role.name}`}
                            onClick={() => setDeleting(role)}
                          >
                            <Trash2 />
                          </Button>
                        </span>
                      ),
                    },
                  ]
                : []),
            ]}
          />
        }
      />
      {managing && (
        <RoleDialog
          org={org}
          role={editing === "new" ? undefined : editing}
          open={editing !== undefined}
          onOpenChange={(open) => !open && setEditing(undefined)}
        />
      )}
      {managing && deleting && (
        <DeleteRoleDialog
          org={org}
          role={deleting}
          others={roles.filter((role) => role.id !== deleting.id)}
          onOpenChange={(open) => !open && setDeleting(undefined)}
        />
      )}
    </>
  );
}

function ActionList<T extends string>({
  legend,
  description,
  actions,
  value,
  onChange,
}: {
  legend: string;
  description: string;
  actions: { value: T; text: string; description: string }[];
  value: T[];
  onChange: (value: T[]) => void;
}) {
  return (
    <FieldSet>
      <FieldLegend variant="label">{legend}</FieldLegend>
      <FieldDescription>{description}</FieldDescription>
      <div className="grid grid-cols-1 gap-x-6 gap-y-3 rounded-md border p-3 sm:grid-cols-2">
        {actions.map((action) => {
          const id = `action-${legend}-${action.value}`;
          return (
            <div key={action.value} className="flex items-start gap-2.5">
              <Checkbox
                id={id}
                className="mt-0.5"
                checked={value.includes(action.value)}
                onCheckedChange={(checked) =>
                  onChange(checked === true ? [...value, action.value] : value.filter((held) => held !== action.value))
                }
              />
              <label htmlFor={id} className="flex min-w-0 cursor-pointer flex-col">
                <span>{action.text}</span>
                <span className="type-meta text-muted-foreground">{action.description}</span>
              </label>
            </div>
          );
        })}
      </div>
    </FieldSet>
  );
}

function RoleDialog({
  org,
  role,
  open,
  onOpenChange,
}: {
  org: string;
  role?: CustomRole;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const meta = useServerMeta();
  const [name, setName] = useState(role?.name ?? "");
  const [description, setDescription] = useState(role?.description ?? "");
  const [base, setBase] = useState<"viewer" | "guest">(role?.base === "guest" ? "guest" : "viewer");
  const [orgActions, setOrgActions] = useState<OrgActionOption[]>(role?.orgActions ?? []);
  const [projectActions, setProjectActions] = useState<ProjectAction[]>(role?.projectActions ?? []);
  const [seen, setSeen] = useState(role?.id);
  if (open && seen !== role?.id) {
    setSeen(role?.id);
    setName(role?.name ?? "");
    setDescription(role?.description ?? "");
    setBase(role?.base === "guest" ? "guest" : "viewer");
    setOrgActions(role?.orgActions ?? []);
    setProjectActions(role?.projectActions ?? []);
  }
  const body = { name, description, base, orgActions: orgActions as OrgAction[], projectActions };
  const save = useAction(
    () =>
      role
        ? unwrap(api.PATCH("/api/v1/orgs/{org}/roles/{id}", { params: { path: { org, id: role.id } }, body }))
        : unwrap(api.POST("/api/v1/orgs/{org}/roles", { params: { path: { org } }, body })),
    {
      success: (saved) => (role ? `${saved.name} saved` : `${saved.name} created`),
      invalidates: [[...keys.org(org), "roles"], [...keys.org(org)]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setSeen(undefined);
      }}
      size="lg"
      title={role ? `Edit ${role.name}` : "New role"}
      description="Pick what the role may do beyond reading. Its holders get exactly these actions, and those of any other role they hold."
      submitLabel={role ? "Save role" : "Create role"}
      errorTitle={role ? "Role not saved" : "Role not created"}
      submitDisabled={!name.trim()}
      onSubmit={() => save.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="role-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="role-name"
              placeholder="Incident responder"
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          )}
        </DialogField>
      </Field>
      <Field>
        <FieldLabel htmlFor="role-description">Description</FieldLabel>
        <DialogField name="description">
          {(error) => (
            <Textarea
              id="role-description"
              rows={2}
              placeholder="Runs checks and answers incidents in every project it reaches."
              aria-invalid={Boolean(error) || undefined}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
          )}
        </DialogField>
      </Field>
      <RadioCards<"viewer" | "guest">
        legend="Reads as"
        name="role-base"
        value={base}
        onValueChange={setBase}
        columns={2}
        options={[
          {
            value: "viewer",
            title: "Viewer",
            description: "Reads every project open to the organization, and what belongs to the organization.",
          },
          { value: "guest", title: "Guest", description: "Reads only the projects it is given." },
        ]}
      />
      <DialogField name="orgActions">
        {() => (
          <ActionList
            legend="Across the organization"
            description="Settings and what belongs to no one project."
            actions={orgActionsFor(meta.plans)}
            value={orgActions}
            onChange={setOrgActions}
          />
        )}
      </DialogField>
      <DialogField name="projectActions">
        {() => (
          <ActionList
            legend="In each project it reaches"
            description={`Taken in every project the holder reaches, beside what a ${PROJECT_ROLES[2]?.text.toLowerCase()} reads.`}
            actions={PROJECT_ACTIONS}
            value={projectActions}
            onChange={setProjectActions}
          />
        )}
      </DialogField>
    </FormDialog>
  );
}

function DeleteRoleDialog({
  org,
  role,
  others,
  onOpenChange,
}: {
  org: string;
  role: CustomRole;
  others: CustomRole[];
  onOpenChange: (open: boolean) => void;
}) {
  const held = holderCount(role) > 0;
  const [replacement, setReplacement] = useState("viewer");
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/roles/{id}", {
          params: { path: { org, id: role.id }, query: held ? { replacement } : {} },
        }),
      ),
    {
      success: `${role.name} deleted`,
      invalidates: [[...keys.org(org)]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open
      onOpenChange={onOpenChange}
      title={`Delete ${role.name}?`}
      description={
        held
          ? `${holdersText(role)} hold it. They move to the role you pick, in the same change.`
          : "Nobody holds it, so it goes at once."
      }
      submitLabel="Delete role"
      destructive
      errorTitle="Role not deleted"
      onSubmit={() => remove.mutateAsync(undefined)}
    >
      {held && (
        <Field>
          <FieldLabel>Move its holders to</FieldLabel>
          <DialogField name="replacement">
            {() => (
              <Select value={replacement} onValueChange={setReplacement}>
                <SelectTrigger aria-label="Move its holders to">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {PROJECT_ROLES.map((r) => (
                    <SelectItem key={r.value} value={r.value}>
                      {r.text}
                    </SelectItem>
                  ))}
                  {others.map((other) => (
                    <SelectItem key={other.id} value={other.id}>
                      {other.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
          </DialogField>
          <FieldDescription>
            A built-in role applies everywhere the custom role was held: in the organization and in each project.
          </FieldDescription>
        </Field>
      )}
    </FormDialog>
  );
}
