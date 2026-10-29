import { createFileRoute } from "@tanstack/react-router";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { initials } from "#/components/app/app-sidebar";
import { Badge } from "#/components/ui/badge";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { FolderLock, ShieldCheck, Trash2, UserPlus } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { invitationsQuery, keys, meQuery, membersQuery, projectsQuery } from "#/api/queries";
import { StatusBadge } from "#/components/app/status";
import { Checkbox } from "#/components/ui/checkbox";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { DataTable, Truncate } from "#/components/app/data-table";
import { PageHeader } from "#/components/app/page";
import { RadioCards } from "#/components/app/radio-cards";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Role = Schemas["Role"];

export const Route = createFileRoute("/_app/$org/settings/members")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(membersQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  staticData: { crumb: "Members" },
  head: () => ({ meta: [{ title: "Members · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Members,
});

const ROLES: { value: Role; text: string }[] = [
  { value: "owner", text: "Owner" },
  { value: "admin", text: "Admin" },
  { value: "member", text: "Member" },
  { value: "viewer", text: "Viewer" },
];

function Members() {
  const { org } = Route.useParams();
  const { role } = Route.useRouteContext();
  const { data: members } = useSuspenseQuery(membersQuery(org));
  const { data: me } = useSuspenseQuery(meQuery);
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [limiting, setLimiting] = useState<Schemas["Member"]>();
  const projectName = (id: string) => projects.find((p) => p.id === id)?.name ?? "Deleted project";
  const admin = role === "owner" || role === "admin";
  const [inviting, setInviting] = useCreateDialog();
  const invitations = useQuery({ ...invitationsQuery(org), enabled: admin });
  const invalidates = [
    [...keys.org(org), "members"],
    [...keys.org(org), "invitations"],
  ];
  const change = useAction(
    ({ user, role }: { user: string; role: Role }) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/members/{user}", {
          params: { path: { org, user } },
          body: { role },
        }),
      ),
    { success: "Role changed", invalidates },
  );
  const remove = useAction(
    (user: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/members/{user}", { params: { path: { org, user } } })),
    { success: "Removed", invalidates, inline: true },
  );
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/invitations/{id}", { params: { path: { org, id } } })),
    { success: "Invitation revoked", invalidates, inline: true },
  );

  const roleText = (r: string) => ROLES.find((x) => x.value === r)?.text ?? r;
  return (
    <>
      <PageHeader
        title="Members"
        description="Owners manage owners and billing; admins manage settings; members edit checks; viewers look."
      />
      <SettingsCard
        id="members"
        title="People"
        description="Everyone in the organization and the role they hold."
        headerActions={
          admin && (
            <Button size="sm" onClick={() => setInviting(true)}>
              <UserPlus /> Invite member
            </Button>
          )
        }
        hint={`${members.length} ${members.length === 1 ? "member" : "members"}`}
        list={
          <DataTable
            bare
            label="Members"
            rows={members}
            rowKey={(m) => m.userId}
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (member) => (
                  <span className="flex min-w-0 items-center gap-2.5">
                    <span
                      aria-hidden
                      className="flex size-6 shrink-0 items-center justify-center rounded-full bg-muted type-label text-muted-foreground"
                    >
                      {initials(member.name)}
                    </span>
                    <span className="truncate font-medium">{member.name}</span>
                    {member.userId === me.user.id && <span className="shrink-0 text-muted-foreground">(you)</span>}
                    {member.suspended && <StatusBadge status="suspended" className="shrink-0" />}
                    {member.restricted && (
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <Badge variant="outline" className="shrink-0 font-normal text-muted-foreground">
                            {member.projects.length === 0
                              ? "No projects"
                              : `${member.projects.length} ${member.projects.length === 1 ? "project" : "projects"}`}
                          </Badge>
                        </TooltipTrigger>
                        <TooltipContent>
                          {member.projects.length === 0
                            ? "Restricted to no projects yet"
                            : `Only ${member.projects.map((p) => `${projectName(p.projectId)} (${roleText(p.role)})`).join(", ")}`}
                        </TooltipContent>
                      </Tooltip>
                    )}
                  </span>
                ),
              },
              {
                id: "email",
                header: "Email",
                hideBelow: "lg",
                width: "w-56 max-w-56",
                cell: (member) => <Truncate className="text-muted-foreground">{member.email}</Truncate>,
              },
              {
                id: "mfa",
                header: "2FA",
                hideBelow: "md",
                cell: (member) =>
                  member.mfaEnabled ? (
                    <span className="inline-flex items-center gap-1.5 text-muted-foreground">
                      <ShieldCheck aria-hidden className="size-4 text-ok-foreground" /> On
                    </span>
                  ) : (
                    <span className="text-faint">Off</span>
                  ),
              },
              {
                id: "role",
                header: "Role",
                cell: (member) =>
                  admin && member.userId !== me.user.id ? (
                    <Select
                      value={member.role}
                      onValueChange={(value) => change.mutate({ user: member.userId, role: value as Role })}
                    >
                      <SelectTrigger size="sm" aria-label={`Role of ${member.name}`} className="w-28">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {ROLES.filter((r) => role === "owner" || r.value !== "owner").map((r) => (
                          <SelectItem key={r.value} value={r.value}>
                            {r.text}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  ) : (
                    <span className="text-muted-foreground">{roleText(member.role)}</span>
                  ),
              },
              {
                id: "joined",
                header: "Joined",
                align: "end",
                hideBelow: "md",
                cell: (member) => <Timestamp iso={member.joinedAt} className="text-muted-foreground" />,
              },
              {
                id: "projects",
                header: <span className="sr-only">Projects</span>,
                align: "end",
                cell: (member) =>
                  admin &&
                  (member.role === "member" || member.role === "viewer") && (
                    <Button
                      variant="ghost"
                      size="sm"
                      aria-label={`Projects ${member.name} reaches`}
                      onClick={() => setLimiting(member)}
                    >
                      <FolderLock /> Projects
                    </Button>
                  ),
              },
              {
                id: "remove",
                header: <span className="sr-only">Remove</span>,
                width: "w-10",
                cell: (member) => {
                  const self = member.userId === me.user.id;
                  return (
                    (admin || self) && (
                      <ConfirmDialog
                        title={self ? "Leave this organization?" : `Remove ${member.name}?`}
                        description={
                          self ? "You lose access until someone invites you again." : "They lose access at once."
                        }
                        action={self ? "Leave organization" : "Remove member"}
                        onConfirm={() => remove.mutateAsync(member.userId)}
                      >
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          aria-label={self ? "Leave organization" : `Remove ${member.name}`}
                        >
                          <Trash2 />
                        </Button>
                      </ConfirmDialog>
                    )
                  );
                },
              },
            ]}
          />
        }
      />
      {admin && invitations.data && invitations.data.length > 0 && (
        <SettingsCard
          id="pending"
          title="Pending invitations"
          description="Each link works for 7 days. Revoke one sent to the wrong address."
          list={
            <DataTable
              bare
              label="Pending invitations"
              rows={invitations.data}
              rowKey={(inv) => inv.id}
              columns={[
                {
                  id: "email",
                  header: "Email",
                  grow: true,
                  cell: (inv) => <span className="truncate">{inv.email}</span>,
                },
                { id: "role", header: "Role", cell: (inv) => roleText(inv.role) },
                {
                  id: "expires",
                  header: "Expires",
                  align: "end",
                  hideBelow: "sm",
                  cell: (inv) => <Timestamp iso={inv.expiresAt} className="text-muted-foreground" />,
                },
                {
                  id: "revoke",
                  header: <span className="sr-only">Revoke</span>,
                  width: "w-10",
                  cell: (inv) => (
                    <ConfirmDialog
                      title={`Revoke the invitation to ${inv.email}?`}
                      description="The link stops working at once."
                      action="Revoke invitation"
                      onConfirm={() => revoke.mutateAsync(inv.id)}
                    >
                      <Button variant="ghost" size="icon-sm" aria-label={`Revoke invitation to ${inv.email}`}>
                        <Trash2 />
                      </Button>
                    </ConfirmDialog>
                  ),
                },
              ]}
            />
          }
        />
      )}

      {admin && <InviteDialog org={org} open={inviting} onOpenChange={setInviting} />}
      <ProjectAccessDialog
        org={org}
        member={limiting}
        projects={projects}
        onOpenChange={(open) => !open && setLimiting(undefined)}
      />
    </>
  );
}

function InviteDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<Role>("member");
  const invite = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/invitations", { params: { path: { org } }, body: { email, role } })),
    {
      success: (inv) => `Invitation sent to ${inv.email}`,
      invalidates: [[...keys.org(org), "invitations"]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setEmail("");
          setRole("member");
        }
      }}
      title="Invite a member"
      description="They get an email with a link that works for 7 days."
      submitLabel="Send invitation"
      errorTitle="Invitation not sent"
      submitDisabled={!email.trim()}
      onSubmit={() => invite.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="invite-email">Email</FieldLabel>
        <DialogField name="email">
          {(error) => (
            <Input
              id="invite-email"
              type="email"
              placeholder="teammate@example.com"
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error) || undefined}
              value={email}
              onChange={(e) => setEmail(e.target.value)}
            />
          )}
        </DialogField>
      </Field>
      <Field>
        <FieldLabel>Role</FieldLabel>
        <Select value={role} onValueChange={(v) => setRole(v as Role)}>
          <SelectTrigger aria-label="Role">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {ROLES.filter((r) => r.value !== "owner").map((r) => (
              <SelectItem key={r.value} value={r.value}>
                {r.text}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <FieldDescription>Admins manage settings and alerts; members create and edit checks.</FieldDescription>
      </Field>
    </FormDialog>
  );
}

const PROJECT_ROLES: { value: Role; text: string }[] = [
  { value: "admin", text: "Admin" },
  { value: "member", text: "Member" },
  { value: "viewer", text: "Viewer" },
];

function ProjectAccessDialog({
  org,
  member,
  projects,
  onOpenChange,
}: {
  org: string;
  member: Schemas["Member"] | undefined;
  projects: Schemas["Project"][];
  onOpenChange: (open: boolean) => void;
}) {
  return (
    <ProjectAccessForm key={member?.userId} org={org} member={member} projects={projects} onOpenChange={onOpenChange} />
  );
}

function ProjectAccessForm({
  org,
  member,
  projects,
  onOpenChange,
}: {
  org: string;
  member: Schemas["Member"] | undefined;
  projects: Schemas["Project"][];
  onOpenChange: (open: boolean) => void;
}) {
  const [mode, setMode] = useState<"all" | "some">(member?.restricted ? "some" : "all");
  const [picked, setPicked] = useState<Map<string, Role>>(
    () => new Map(member?.projects.map((p) => [p.projectId, p.role])),
  );
  const save = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/members/{user}/projects", {
          params: { path: { org, user: member?.userId ?? "" } },
          body: {
            projects: mode === "all" ? null : [...picked].map(([projectId, role]) => ({ projectId, role })),
          },
        }),
      ),
    { success: "Project access saved", invalidates: [[...keys.org(org), "members"]], inline: true },
  );
  const toggle = (id: string, on: boolean) =>
    setPicked((current) => {
      const next = new Map(current);
      if (on) next.set(id, member?.role === "viewer" ? "viewer" : "member");
      else next.delete(id);
      return next;
    });
  return (
    <FormDialog
      open={member !== undefined}
      onOpenChange={onOpenChange}
      title={`Projects ${member?.name ?? ""} reaches`}
      description="Limited to some projects, they see and change only those, with the role given for each, and read organization settings without changing them."
      submitLabel="Save access"
      errorTitle="Project access not saved"
      submitDisabled={mode === "some" && picked.size === 0}
      onSubmit={() => save.mutateAsync(undefined)}
    >
      <RadioCards
        legend="Reach"
        name="project-reach"
        value={mode}
        onValueChange={setMode}
        columns={2}
        options={[
          { value: "all", title: "Every project", description: "With their organization role." },
          { value: "some", title: "Only some projects", description: "Picked below, each with its own role." },
        ]}
      />
      {mode === "some" && (
        <div className="flex flex-col divide-y rounded-md border">
          {projects.map((project) => {
            const role = picked.get(project.id);
            return (
              <div key={project.id} className="flex h-12 items-center gap-3 px-3">
                <Checkbox
                  id={`limit-${project.id}`}
                  checked={role !== undefined}
                  onCheckedChange={(checked) => toggle(project.id, checked === true)}
                />
                <label htmlFor={`limit-${project.id}`} className="flex-1 cursor-pointer truncate">
                  {project.name}
                </label>
                {role !== undefined && (
                  <Select
                    value={role}
                    onValueChange={(value) => setPicked((current) => new Map(current).set(project.id, value as Role))}
                  >
                    <SelectTrigger size="sm" aria-label={`Role in ${project.name}`} className="w-28">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {PROJECT_ROLES.map((r) => (
                        <SelectItem key={r.value} value={r.value}>
                          {r.text}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                )}
              </div>
            );
          })}
        </div>
      )}
    </FormDialog>
  );
}
