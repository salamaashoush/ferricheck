import { createFileRoute } from "@tanstack/react-router";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { initials } from "#/components/app/nav";
import { Badge } from "#/components/ui/badge";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { z } from "zod";
import { ShieldCheck, Trash2, UserPlus } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { invitationsQuery, keys, meQuery, membersQuery, orgQuery, projectsQuery } from "#/api/queries";
import { StatusBadge } from "#/components/app/status";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { DataTable, Truncate } from "#/components/app/data-table";
import { PageHeader } from "#/components/app/page";
import { ProjectGrants, projectRoleText } from "#/components/app/project-grants";
import type { Grant } from "#/components/app/project-grants";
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
  // `project` ticks a project in the invite dialog, for a link from a project's setup guide.
  validateSearch: z.object({ create: z.boolean().optional(), project: z.string().optional() }),
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(membersQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  staticData: { crumb: "Members" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Members,
});

const ROLES: { value: Role; text: string; description: string }[] = [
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

function Members() {
  const { org } = Route.useParams();
  const { data: members } = useSuspenseQuery(membersQuery(org));
  const { data: me } = useSuspenseQuery(meQuery);
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const projectName = (id: string) => projects.find((p) => p.id === id)?.name ?? "a project";
  const admin = organization.can.includes("members.manage");
  const owners = organization.can.includes("owners.manage");
  const memberships = (grants: Grant[]) =>
    grants.map((grant) => `${projectName(grant.projectId)} (${projectRoleText(grant.role)})`).join(", ");
  const [inviting, setInviting] = useCreateDialog(["project"]);
  const { project: invitingTo } = Route.useSearch();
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
    { success: "Member removed", invalidates, inline: true },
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
        description="Admins manage settings and every project; members and viewers reach projects open to the organization; guests reach only the projects they are added to. Project memberships are set on each project's Access cards."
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
                    {(member.projects.length > 0 || member.role === "guest") && (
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
                            ? "A guest of no project yet, so they reach nothing"
                            : `Member of ${memberships(member.projects)}`}
                        </TooltipContent>
                      </Tooltip>
                    )}
                  </span>
                ),
              },
              {
                id: "email",
                header: "Email",
                // The settings column is narrower than the window, so the name keeps the room it needs until 2xl.
                hideBelow: "2xl",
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
                  admin && member.userId !== me.user.id && (owners || member.role !== "owner") ? (
                    <Select
                      value={member.role}
                      onValueChange={(value) => change.mutate({ user: member.userId, role: value as Role })}
                    >
                      <SelectTrigger size="sm" aria-label={`Role of ${member.name}`} className="w-28">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {ROLES.filter((r) => owners || r.value !== "owner").map((r) => (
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
                id: "remove",
                header: <span className="sr-only">Remove</span>,
                width: "w-10",
                cell: (member) =>
                  admin &&
                  member.userId !== me.user.id &&
                  (owners || member.role !== "owner") && (
                    <ConfirmDialog
                      title={`Remove ${member.name}?`}
                      description="They lose access at once."
                      action="Remove member"
                      onConfirm={() => remove.mutateAsync(member.userId)}
                    >
                      <Button variant="ghost" size="icon-sm" aria-label={`Remove ${member.name}`}>
                        <Trash2 />
                      </Button>
                    </ConfirmDialog>
                  ),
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
                  id: "projects",
                  header: "Projects",
                  hideBelow: "md",
                  cell: (inv) => (
                    <Truncate className="text-muted-foreground">
                      {inv.projects.length > 0 ? memberships(inv.projects) : "None"}
                    </Truncate>
                  ),
                },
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

      {admin && (
        <InviteDialog
          org={org}
          projects={projects}
          open={inviting}
          onOpenChange={setInviting}
          preset={projects.find((p) => p.slug === invitingTo)?.id}
        />
      )}
    </>
  );
}

function InviteDialog({
  org,
  projects,
  open,
  onOpenChange,
  preset,
}: {
  org: string;
  projects: Schemas["Project"][];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** A project to tick when the dialog opens. */
  preset?: string;
}) {
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<Role>("member");
  const [grants, setGrants] = useState<Grant[]>([]);
  useEffect(() => {
    if (open && preset) setGrants([{ projectId: preset, role: "member" }]);
  }, [open, preset]);
  const invite = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/invitations", {
          params: { path: { org } },
          body: { email, role, projects: grants },
        }),
      ),
    {
      success: (inv) => `Invitation sent to ${inv.email}`,
      invalidates: [
        [...keys.org(org), "invitations"],
        [...keys.org(org), "setup"],
      ],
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
          setGrants([]);
        }
      }}
      size="lg"
      title="Invite a member"
      description="They get an email with a link that works for 7 days, and join with the role and memberships below."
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
        <FieldLabel>Organization role</FieldLabel>
        <Select value={role} onValueChange={(v) => setRole(v as Role)}>
          <SelectTrigger aria-label="Organization role">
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
        <FieldDescription>{ROLES.find((r) => r.value === role)?.description}</FieldDescription>
      </Field>
      <DialogField name="projects">
        {() => (
          <ProjectGrants
            projects={projects}
            value={grants}
            onChange={setGrants}
            description={
              role === "guest"
                ? "A guest reaches these projects and nothing else."
                : "Optional. A membership gives more than the organization role does in that project, never less."
            }
          />
        )}
      </DialogField>
    </FormDialog>
  );
}
