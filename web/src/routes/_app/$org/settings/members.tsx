import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Mail, Trash2, UserPlus } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { invitationsQuery, keys, meQuery, membersQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { Page, PageHeader } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ago } from "#/lib/format";

type Role = Schemas["Role"];

export const Route = createFileRoute("/_app/$org/settings/members")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(membersQuery(params.org)),
  head: () => ({ meta: [{ title: "Members · ferricheck" }] }),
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
    },
  );
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/invitations/{id}", { params: { path: { org, id } } })),
    { success: "Invitation revoked", invalidates },
  );

  return (
    <Page className="max-w-4xl">
      <PageHeader
        title="Members"
        description="Owners manage owners and billing; admins manage settings; members edit checks; viewers look."
      />
      <div className="flex flex-col gap-6">
        {admin && (
          <Card>
            <CardHeader>
              <CardTitle className="flex items-center gap-2 text-base">
                <UserPlus className="size-4" /> Invite
              </CardTitle>
              <CardDescription>They get an email with a link that works for 7 days.</CardDescription>
            </CardHeader>
            <CardContent>
              <form
                method="post"
                className="flex flex-wrap gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (email.trim()) invite.mutate(undefined);
                }}
              >
                <Input
                  type="email"
                  placeholder="teammate@example.com"
                  value={email}
                  onChange={(e) => setEmail(e.target.value)}
                  className="min-w-60 flex-1"
                />
                <Select value={inviteRole} onValueChange={(v) => setInviteRole(v as Role)}>
                  <SelectTrigger className="w-32">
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
                <Button type="submit" disabled={!email.trim() || invite.isPending}>
                  Send invitation
                </Button>
              </form>
              {invitations.data && invitations.data.length > 0 && (
                <ul className="mt-4 flex flex-col divide-y text-sm">
                  {invitations.data.map((inv) => (
                    <li key={inv.id} className="flex items-center gap-3 py-2">
                      <Mail className="size-4 text-muted-foreground" />
                      <span className="flex-1">{inv.email}</span>
                      <Badge variant="outline" className="capitalize">
                        {inv.role}
                      </Badge>
                      <span className="text-muted-foreground">expires {ago(inv.expiresAt)}</span>
                      <Button variant="ghost" size="icon-sm" onClick={() => revoke.mutate(inv.id)} aria-label="Revoke">
                        <Trash2 />
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </CardContent>
          </Card>
        )}
        <Card>
          <CardContent>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Role</TableHead>
                  <TableHead className="hidden md:table-cell">Joined</TableHead>
                  <TableHead className="w-10" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {members.map((member) => {
                  const self = member.userId === me.user.id;
                  return (
                    <TableRow key={member.userId}>
                      <TableCell>
                        <div className="font-medium">
                          {member.name} {self && <span className="text-muted-foreground">(you)</span>}
                        </div>
                        <div className="text-xs text-muted-foreground">{member.email}</div>
                      </TableCell>
                      <TableCell>
                        {admin && !self ? (
                          <Select
                            value={member.role}
                            onValueChange={(value) => change.mutate({ user: member.userId, role: value as Role })}
                          >
                            <SelectTrigger size="sm" className="w-32">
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
                          <Badge variant="outline" className="capitalize">
                            {member.role}
                          </Badge>
                        )}
                      </TableCell>
                      <TableCell className="hidden text-muted-foreground md:table-cell">
                        {ago(member.joinedAt)}
                      </TableCell>
                      <TableCell>
                        {(admin || self) && (
                          <Confirm
                            title={self ? "Leave this organization?" : `Remove ${member.name}?`}
                            description={
                              self ? "You lose access until someone invites you again." : "They lose access at once."
                            }
                            action={self ? "Leave" : "Remove"}
                            onConfirm={() => remove.mutate(member.userId)}
                          >
                            <Button variant="ghost" size="icon-sm" aria-label="Remove">
                              <Trash2 />
                            </Button>
                          </Confirm>
                        )}
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
