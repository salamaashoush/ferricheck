import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { FolderLock, ShieldCheck, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { invitationsQuery, keys, meQuery, membersQuery, projectsQuery } from "#/api/queries";
import { StatusBadge } from "#/components/app/status";
import { Checkbox } from "#/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { ActionError } from "#/components/app/inline-alert";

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
  const [email, setEmail] = useState("");
  const [inviteRole, setInviteRole] = useState<Role>("member");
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
    { success: "Removed", invalidates },
  );
  const invite = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/invitations", {
          params: { path: { org } },
          body: { email, role: inviteRole },
        }),
      ),
    {
      success: (inv) => `Invitation sent to ${inv.email}`,
      invalidates,
      onSuccess: () => setEmail(""),
      inline: true,
    },
  );
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/invitations/{id}", { params: { path: { org, id } } })),
    { success: "Invitation revoked", invalidates },
  );

  const roleText = (r: string) => ROLES.find((x) => x.value === r)?.text ?? r;
  return (
    <Narrow>
      <PageHeader
        title="Members"
        description="Owners manage owners and billing; admins manage settings; members edit checks; viewers look."
      />
      {admin && (
        <form
          method="post"
          onSubmit={(event) => {
            event.preventDefault();
            if (email.trim()) invite.mutate(undefined);
          }}
        >
          <FormSection
            title="Invite"
            description="They get an email with a link that works for 7 days."
            actions={
              <Button type="submit" size="sm" disabled={!email.trim() || invite.isPending}>
                Send invitation
              </Button>
            }
          >
            <ActionError action={invite} title="Invitation not sent" />
            <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_160px]">
              <Field>
                <FieldLabel htmlFor="invite-email">Email</FieldLabel>
                <Input
                  id="invite-email"
                  type="email"
                  placeholder="teammate@example.com"
                  value={email}
                  onChange={(e) => setEmail(e.target.value)}
                />
              </Field>
              <Field>
                <FieldLabel>Role</FieldLabel>
                <Select value={inviteRole} onValueChange={(v) => setInviteRole(v as Role)}>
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
              </Field>
            </div>
            <FieldDescription>Admins manage settings and alerts; members create and edit checks.</FieldDescription>
          </FormSection>
        </form>
      )}

      {admin && invitations.data && invitations.data.length > 0 && (
        <Section id="pending" title="Pending invitations">
          <DataTable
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
                  <Confirm
                    title={`Revoke the invitation to ${inv.email}?`}
                    description="The link stops working at once."
                    action="Revoke invitation"
                    onConfirm={() => revoke.mutate(inv.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Revoke invitation to ${inv.email}`}>
                      <Trash2 />
                    </Button>
                  </Confirm>
                ),
              },
            ]}
          />
        </Section>
      )}

      <Section id="members" title="People">
        <DataTable
          label="Members"
          rows={members}
          rowKey={(m) => m.userId}
          columns={[
            {
              id: "name",
              header: "Name",
              grow: true,
              cell: (member) => (
                <div className="flex min-w-0 flex-col">
                  <span className="flex min-w-0 items-center gap-2">
                    <span className="truncate font-medium">
                      {member.name}{" "}
                      {member.userId === me.user.id && <span className="font-normal text-muted-foreground">(you)</span>}
                    </span>
                    {member.suspended && <StatusBadge status="suspended" className="type-meta" />}
                  </span>
                  <span className="truncate type-meta text-faint">{member.email}</span>
                  {member.restricted && (
                    <span className="truncate type-meta text-muted-foreground">
                      {member.projects.length === 0
                        ? "No projects"
                        : `Only ${member.projects.map((p) => `${projectName(p.projectId)} (${roleText(p.role)})`).join(", ")}`}
                    </span>
                  )}
                </div>
              ),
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
                    <Confirm
                      title={self ? "Leave this organization?" : `Remove ${member.name}?`}
                      description={
                        self ? "You lose access until someone invites you again." : "They lose access at once."
                      }
                      action={self ? "Leave organization" : "Remove member"}
                      onConfirm={() => remove.mutate(member.userId)}
                    >
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={self ? "Leave organization" : `Remove ${member.name}`}
                      >
                        <Trash2 />
                      </Button>
                    </Confirm>
                  )
                );
              },
            },
          ]}
        />
      </Section>
      <Dialog open={limiting !== undefined} onOpenChange={(open) => !open && setLimiting(undefined)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Projects {limiting?.name} reaches</DialogTitle>
            <DialogDescription>
              Limited to some projects, they see and change only those, with the role given for each, and read
              organization settings without changing them.
            </DialogDescription>
          </DialogHeader>
          {limiting && (
            <ProjectAccess
              key={limiting.userId}
              org={org}
              member={limiting}
              projects={projects}
              onDone={() => setLimiting(undefined)}
            />
          )}
        </DialogContent>
      </Dialog>
    </Narrow>
  );
}

const PROJECT_ROLES: { value: Role; text: string }[] = [
  { value: "admin", text: "Admin" },
  { value: "member", text: "Member" },
  { value: "viewer", text: "Viewer" },
];

function ProjectAccess({
  org,
  member,
  projects,
  onDone,
}: {
  org: string;
  member: Schemas["Member"];
  projects: Schemas["Project"][];
  onDone: () => void;
}) {
  const [picked, setPicked] = useState<Map<string, Role>>(
    () => new Map(member.projects.map((p) => [p.projectId, p.role])),
  );
  const save = useAction(
    (limit: Schemas["ProjectRole"][] | null) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/members/{user}/projects", {
          params: { path: { org, user: member.userId } },
          body: { projects: limit },
        }),
      ),
    {
      success: "Project access saved",
      invalidates: [[...keys.org(org), "members"]],
      onSuccess: onDone,
      inline: true,
    },
  );
  const toggle = (id: string, on: boolean) =>
    setPicked((current) => {
      const next = new Map(current);
      if (on) next.set(id, member.role === "viewer" ? "viewer" : "member");
      else next.delete(id);
      return next;
    });
  return (
    <>
      <ActionError action={save} title="Project access not saved" />
      <div className="flex flex-col divide-y rounded-md border">
        {projects.map((project) => {
          const role = picked.get(project.id);
          return (
            <div key={project.id} className="flex h-11 items-center gap-3 px-3">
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
      <DialogFooter className="mt-2 sm:justify-between">
        <Button variant="ghost" disabled={!member.restricted || save.isPending} onClick={() => save.mutate(null)}>
          Reach every project
        </Button>
        <div className="flex gap-2">
          <Button variant="outline" onClick={onDone}>
            Cancel
          </Button>
          <Button
            disabled={picked.size === 0 || save.isPending}
            onClick={() => save.mutate([...picked].map(([projectId, role]) => ({ projectId, role })))}
          >
            Limit to {picked.size === 1 ? "1 project" : `${picked.size} projects`}
          </Button>
        </div>
      </DialogFooter>
    </>
  );
}
