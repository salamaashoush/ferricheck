import { Link, createFileRoute } from "@tanstack/react-router";
import { useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";
import { Globe, Plus, ShieldCheck, Trash2, Users } from "lucide-react";
import { toast } from "sonner";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { domainsQuery, groupRolesQuery, keys, orgQuery, scimTokensQuery, ssoQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { ConfirmDialog, DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { ORG_ROLES, RolePicker, bodyOf, choiceOf, roleText, useCustomRoles } from "#/components/app/roles";
import type { RoleChoice } from "#/components/app/roles";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/settings/sso/")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("sso.manage")) return;
    await Promise.all([
      context.queryClient.ensureQueryData(ssoQuery(params.org)),
      context.queryClient.ensureQueryData(domainsQuery(params.org)),
      context.queryClient.ensureQueryData(groupRolesQuery(params.org)),
      context.queryClient.ensureQueryData(scimTokensQuery(params.org)),
    ]);
  },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: SingleSignOn,
});

function SingleSignOn() {
  const { org } = Route.useParams();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  if (!organization.can.includes("sso.manage")) {
    return (
      <>
        <PageHeader title="Single sign-on" />
        <InlineAlert title="Only owners and admins manage single sign-on" />
      </>
    );
  }
  return (
    <>
      <PageHeader
        title="Single sign-on"
        description="Sign members in through your identity provider, provision them from it, and map its groups to roles."
      />
      <Provider />
      <Domains />
      <GroupRoles />
      <Provisioning />
    </>
  );
}

function Detail({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <dt className="type-label text-faint">{label}</dt>
      <dd className="min-w-0 truncate">{children}</dd>
    </div>
  );
}

function Provider() {
  const { org } = Route.useParams();
  const { data: settings } = useSuspenseQuery(ssoQuery(org));
  const connection = settings.connection;
  const remove = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/sso", { params: { path: { org } } })), {
    success: "Identity provider removed",
    invalidates: [[...keys.org(org), "sso"]],
    inline: true,
  });
  return (
    <SettingsCard
      id="provider"
      title="Identity provider"
      description="Any OpenID Connect provider: Okta, Microsoft Entra ID, Google Workspace and others."
      collapsible
      summary={
        connection
          ? [
              connection.enabled ? "Enabled" : "Off",
              connection.protocol === "saml" ? "SAML" : "OIDC",
              connection.requireSso && "SSO required",
            ]
          : ["Not configured"]
      }
      headerActions={
        <Button size="sm" variant={connection ? "outline" : "default"} asChild>
          <Link to="/$org/settings/sso/provider" params={{ org }}>
            {connection ? "Configure" : "Set up"}
          </Link>
        </Button>
      }
      actions={
        connection && (
          <ConfirmDialog
            title="Remove the identity provider?"
            description="Members sign in with passwords again; their accounts and roles stay."
            action="Remove provider"
            onConfirm={() => remove.mutateAsync(undefined)}
          >
            <Button variant="ghost" size="sm" className="text-destructive-foreground">
              <Trash2 /> Remove
            </Button>
          </ConfirmDialog>
        )
      }
    >
      {connection ? (
        <dl className="grid gap-4 sm:grid-cols-2">
          <Detail label="Status">
            <StatusBadge
              status={connection.enabled ? "active" : "paused"}
              label={connection.enabled ? "Signing members in" : "Off"}
            />
          </Detail>
          <Detail label={connection.protocol === "saml" ? "SAML provider" : "Issuer"}>
            <span className="font-mono type-meta" title={connection.issuer ?? undefined}>
              {connection.issuer}
            </span>
          </Detail>
          <Detail label="New accounts">
            {connection.jit ? `Created on first sign-in, as ${statusLabel(connection.defaultRole)}` : "Invited only"}
          </Detail>
          <Detail label="Passwords">{connection.requireSso ? "Single sign-on required" : "Still allowed"}</Detail>
        </dl>
      ) : (
        <p className="text-muted-foreground">Not configured. Members sign in with a password, GitHub or Google.</p>
      )}
    </SettingsCard>
  );
}

function AddDomainDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [domain, setDomain] = useState("");
  const add = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/domains", { params: { path: { org } }, body: { domain } })),
    {
      success: "Domain added; publish its TXT record next",
      invalidates: [[...keys.org(org), "domains"]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setDomain("");
      }}
      size="sm"
      title="Add a domain"
      description="You prove it is yours with a DNS record next."
      submitLabel="Add domain"
      errorTitle="Domain not added"
      submitDisabled={!domain.trim()}
      onSubmit={() => add.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="sso-domain">Domain</FieldLabel>
        <DialogField name="domain">
          {(error) => (
            <Input
              id="sso-domain"
              placeholder="acme.com"
              value={domain}
              onChange={(e) => setDomain(e.target.value)}
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function Domains() {
  const { org } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: domains } = useSuspenseQuery(domainsQuery(org));
  const [adding, setAdding] = useState(false);
  const [verifyError, setVerifyError] = useState<{ id: string; message: string }>();
  const invalidates = [[...keys.org(org), "domains"]];
  // A record not yet visible is the usual answer, so it is shown beside the
  // record rather than as a toast.
  const verify = useMutation({
    mutationFn: (id: string) =>
      unwrap(api.POST("/api/v1/orgs/{org}/domains/{id}/verify", { params: { path: { org, id } } })),
    onMutate: () => setVerifyError(undefined),
    onSuccess: async (verified) => {
      toast.success(`${verified.domain} verified`);
      await queryClient.invalidateQueries({ queryKey: invalidates[0] });
    },
    onError: (cause, id) => setVerifyError({ id, message: errorMessage(cause) }),
  });
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/domains/{id}", { params: { path: { org, id } } })),
    { success: "Domain removed", invalidates, inline: true },
  );
  const pending = domains.filter((d) => !d.verifiedAt);
  const verifiedCount = domains.length - pending.length;
  return (
    <>
      <SettingsCard
        id="domains"
        title="Domains"
        description="Prove your email domains with a DNS record. Only verified domains route sign-in to your provider or accept provisioned people."
        collapsible
        summary={
          domains.length === 0
            ? ["No domains"]
            : [
                `${domains.length} ${domains.length === 1 ? "domain" : "domains"}`,
                pending.length > 0 ? `${pending.length} pending` : `${verifiedCount} verified`,
              ]
        }
        headerActions={
          <Button size="sm" onClick={() => setAdding(true)}>
            <Plus /> Add domain
          </Button>
        }
        list={
          <DataTable
            bare
            label="Domains"
            rows={domains}
            rowKey={(d) => d.id}
            empty={
              <EmptyState
                icon={Globe}
                variant="inline"
                title="No domains yet."
                description="Add the domain of your work email addresses."
              />
            }
            columns={[
              {
                id: "domain",
                header: "Domain",
                grow: true,
                cell: (d) => <span className="truncate font-medium">{d.domain}</span>,
              },
              {
                id: "status",
                header: "Status",
                cell: (d) =>
                  d.verifiedAt ? (
                    <StatusBadge status="passed" label="Verified" />
                  ) : (
                    <StatusBadge status="pending" label="Waiting for DNS" />
                  ),
              },
              {
                id: "actions",
                header: <span className="sr-only">Actions</span>,
                align: "end",
                cell: (d) => (
                  <div className="flex items-center justify-end gap-1">
                    {!d.verifiedAt && (
                      <Button
                        variant="outline"
                        size="sm"
                        disabled={verify.isPending}
                        onClick={() => verify.mutate(d.id)}
                      >
                        Verify
                      </Button>
                    )}
                    <ConfirmDialog
                      title={`Remove ${d.domain}?`}
                      description="Sign-in and provisioning stop accepting its addresses."
                      action="Remove domain"
                      onConfirm={() => remove.mutateAsync(d.id)}
                    >
                      <Button variant="ghost" size="icon-sm" aria-label={`Remove ${d.domain}`}>
                        <Trash2 />
                      </Button>
                    </ConfirmDialog>
                  </div>
                ),
              },
            ]}
          />
        }
      />
      {pending.map((d) => (
        <SettingsCard
          key={d.id}
          title={`Publish a TXT record for ${d.domain}`}
          description="Then press Verify. DNS changes can take a few minutes to show."
          collapsible
          summary={["Waiting for DNS"]}
        >
          <div className="grid gap-2 sm:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
            <div className="flex min-w-0 flex-col gap-1">
              <span className="type-label text-faint">Name</span>
              <CodeBlock code={d.recordName} wrap label="Copy record name" />
            </div>
            <div className="flex min-w-0 flex-col gap-1">
              <span className="type-label text-faint">Value</span>
              <CodeBlock code={d.recordValue} wrap label="Copy record value" />
            </div>
          </div>
          {verifyError?.id === d.id && (
            <InlineAlert tone="warn" title="Not verified yet">
              {verifyError.message}
            </InlineAlert>
          )}
        </SettingsCard>
      ))}
      <AddDomainDialog org={org} open={adding} onOpenChange={setAdding} />
    </>
  );
}

function MapGroupDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [group, setGroup] = useState("");
  const [role, setRole] = useState<RoleChoice>("member");
  const custom = useCustomRoles(org);
  const add = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/group-roles", {
          params: { path: { org } },
          body: { groupName: group.trim(), ...bodyOf(role) },
        }),
      ),
    { success: "Group mapped", invalidates: [[...keys.org(org), "group-roles"]], inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setGroup("");
          setRole("member");
        }
      }}
      title="Map a group"
      description="Members in this group get the role at their next sign-in or provisioning update."
      submitLabel="Map group"
      errorTitle="Group not mapped"
      submitDisabled={!group.trim()}
      onSubmit={() => add.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="group-name">Group name</FieldLabel>
        <DialogField name="groupName">
          {(error) => (
            <Input
              id="group-name"
              placeholder="Group, as the provider names it"
              value={group}
              onChange={(e) => setGroup(e.target.value)}
              className="font-mono"
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <Field>
        <FieldLabel>Organization role</FieldLabel>
        <RolePicker
          value={role}
          onChange={setRole}
          builtIn={ORG_ROLES.filter((r) => r.value !== "owner")}
          custom={custom}
          label="Organization role"
        />
        <FieldDescription>
          A custom role mapped here adds its actions for whoever is in the group, on every request. A group&apos;s role
          in one project is a membership there, added from the project&apos;s Access card.
        </FieldDescription>
      </Field>
    </FormDialog>
  );
}

function GroupRoles() {
  const { org } = Route.useParams();
  const { data: mappings } = useSuspenseQuery(groupRolesQuery(org));
  const custom = useCustomRoles(org);
  const [adding, setAdding] = useState(false);
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/group-roles/{id}", { params: { path: { org, id } } })),
    { success: "Mapping removed", invalidates: [[...keys.org(org), "group-roles"]] },
  );
  return (
    <>
      <SettingsCard
        id="groups"
        title="Group roles"
        description="Your provider's groups decide each member's organization role: the highest any of their groups grants; else guest, when one of their groups is a member of a project; else the default role. Changes apply at each member's next sign-in or provisioning update; owners are left alone."
        collapsible
        summary={[
          mappings.length === 0
            ? "No mappings"
            : `${mappings.length} ${mappings.length === 1 ? "mapping" : "mappings"}`,
        ]}
        headerActions={
          <Button size="sm" onClick={() => setAdding(true)}>
            <Plus /> Map group
          </Button>
        }
        list={
          <DataTable
            bare
            label="Group roles"
            rows={mappings}
            rowKey={(m) => m.id}
            empty={
              <EmptyState
                icon={Users}
                variant="inline"
                title="No groups mapped."
                description="Everyone gets the default role."
              />
            }
            columns={[
              {
                id: "group",
                header: "Group",
                grow: true,
                cell: (m) => <span className="truncate font-mono type-meta">{m.groupName}</span>,
              },
              {
                id: "role",
                header: "Role",
                cell: (m) => (
                  <span className="text-muted-foreground">
                    {m.customRoleId ? roleText(choiceOf(m.role, m.customRoleId), custom) : statusLabel(m.role)}
                  </span>
                ),
              },
              {
                id: "remove",
                header: <span className="sr-only">Remove</span>,
                width: "w-10",
                cell: (m) => (
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Remove mapping for ${m.groupName}`}
                    onClick={() => remove.mutate(m.id)}
                  >
                    <Trash2 />
                  </Button>
                ),
              },
            ]}
          />
        }
      />
      <MapGroupDialog org={org} open={adding} onOpenChange={setAdding} />
    </>
  );
}

function CreateScimTokenDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [created, setCreated] = useState<Schemas["ScimTokenCreated"]>();
  const create = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/scim-tokens", { params: { path: { org } }, body: { name } })),
    { invalidates: [[...keys.org(org), "scim-tokens"]], onSuccess: setCreated, inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setCreated(undefined);
        }
      }}
      size="sm"
      title={created ? "Copy your SCIM token" : "Create a SCIM token"}
      description={
        created
          ? "Give your provider the token and the base URL."
          : "Name it after the provider that provisions with it."
      }
      submitLabel="Create token"
      errorTitle="Token not created"
      submitDisabled={!name.trim()}
      onSubmit={async () => {
        await create.mutateAsync(undefined);
        return KEEP_OPEN;
      }}
      result={
        created && (
          <div className="flex flex-col gap-3">
            <SecretReveal title={`SCIM token for ${created.token.name}`} value={created.secret} />
            <div className="flex flex-col gap-1">
              <span className="type-label text-faint">SCIM base URL</span>
              <CodeBlock code={created.baseUrl} wrap label="Copy base URL" />
            </div>
          </div>
        )
      }
    >
      <Field>
        <FieldLabel htmlFor="scim-token-name">Token name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="scim-token-name"
              placeholder="Okta"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function Provisioning() {
  const { org } = Route.useParams();
  const { data: tokens } = useSuspenseQuery(scimTokensQuery(org));
  const [creating, setCreating] = useState(false);
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/scim-tokens/{id}", { params: { path: { org, id } } })),
    { success: "Token revoked", invalidates: [[...keys.org(org), "scim-tokens"]], inline: true },
  );
  return (
    <>
      <SettingsCard
        id="scim"
        title="Provisioning (SCIM)"
        description="Your provider adds, suspends and removes members and keeps groups in sync. Suspending or removing someone ends their sessions and revokes the API keys they made here."
        collapsible
        summary={[tokens.length === 0 ? "No tokens" : `${tokens.length} ${tokens.length === 1 ? "token" : "tokens"}`]}
        headerActions={
          <Button size="sm" onClick={() => setCreating(true)}>
            <Plus /> Create token
          </Button>
        }
        list={
          <DataTable
            bare
            label="SCIM tokens"
            rows={tokens}
            rowKey={(t) => t.id}
            empty={
              <EmptyState
                icon={ShieldCheck}
                variant="inline"
                title="No SCIM tokens."
                description="Create one to give your provider."
              />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (t) => <span className="truncate font-medium">{t.name}</span>,
              },
              {
                id: "prefix",
                header: "Token",
                hideBelow: "sm",
                cell: (t) => <span className="font-mono type-meta text-faint">{t.prefix}…</span>,
              },
              {
                id: "used",
                header: "Last used",
                align: "end",
                cell: (t) =>
                  t.lastUsedAt ? (
                    <Timestamp iso={t.lastUsedAt} className="text-muted-foreground" />
                  ) : (
                    <span className="text-faint">Never</span>
                  ),
              },
              {
                id: "revoke",
                header: <span className="sr-only">Revoke</span>,
                width: "w-10",
                cell: (t) => (
                  <ConfirmDialog
                    title={`Revoke ${t.name}?`}
                    description="Provisioning with it stops at once."
                    action="Revoke token"
                    onConfirm={() => revoke.mutateAsync(t.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Revoke ${t.name}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                ),
              },
            ]}
          />
        }
      />
      <CreateScimTokenDialog org={org} open={creating} onOpenChange={setCreating} />
    </>
  );
}
