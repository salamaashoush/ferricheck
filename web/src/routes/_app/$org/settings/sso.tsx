import { createFileRoute } from "@tanstack/react-router";
import { useMutation, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Globe, Plus, ShieldCheck, Trash2, Users } from "lucide-react";
import { toast } from "sonner";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { domainsQuery, groupRolesQuery, keys, projectsQuery, scimTokensQuery, ssoQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection, clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Role = Schemas["Role"];

const admins = (role: string) => role === "owner" || role === "admin";

export const Route = createFileRoute("/_app/$org/settings/sso")({
  loader: ({ context, params }) =>
    admins(context.role)
      ? Promise.all([
          context.queryClient.ensureQueryData(ssoQuery(params.org)),
          context.queryClient.ensureQueryData(domainsQuery(params.org)),
          context.queryClient.ensureQueryData(groupRolesQuery(params.org)),
          context.queryClient.ensureQueryData(scimTokensQuery(params.org)),
          context.queryClient.ensureQueryData(projectsQuery(params.org)),
        ])
      : undefined,
  staticData: { crumb: "Single sign-on" },
  head: () => ({ meta: [{ title: "Single sign-on · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: SingleSignOn,
});

function SingleSignOn() {
  const { role } = Route.useRouteContext();
  if (!admins(role)) {
    return (
      <Narrow>
        <PageHeader title="Single sign-on" />
        <InlineAlert title="Only owners and admins manage single sign-on" />
      </Narrow>
    );
  }
  return (
    <Narrow>
      <PageHeader
        title="Single sign-on"
        description="Sign members in through your identity provider, provision them from it, and map its groups to roles."
      />
      <Provider />
      <Domains />
      <GroupRoles />
      <Provisioning />
    </Narrow>
  );
}

type ProviderValues = {
  issuer: string;
  clientId: string;
  clientSecret: string;
  enabled: boolean;
  requireSso: boolean;
  jit: boolean;
  defaultRole: Role;
  groupsClaim: string;
};

function Provider() {
  const { org } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: settings } = useSuspenseQuery(ssoQuery(org));
  const connection = settings.connection;
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: {
      issuer: connection?.issuer ?? "",
      clientId: connection?.clientId ?? "",
      clientSecret: "",
      enabled: connection?.enabled ?? true,
      requireSso: connection?.requireSso ?? false,
      jit: connection?.jit ?? true,
      defaultRole: (connection?.defaultRole ?? "member") as Role,
      groupsClaim: connection?.groupsClaim ?? "groups",
    } as ProviderValues,
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: ({ value }) => {
        const fields: Partial<Record<keyof ProviderValues, string>> = {};
        if (!value.issuer.trim()) fields.issuer = "The issuer URL from your provider.";
        if (!value.clientId.trim()) fields.clientId = "The client ID of the app you registered.";
        if (!connection && !value.clientSecret) fields.clientSecret = "The client secret of that app.";
        return Object.keys(fields).length > 0 ? { fields } : undefined;
      },
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        await unwrap(
          api.PUT("/api/v1/orgs/{org}/sso", {
            params: { path: { org } },
            body: {
              issuer: value.issuer.trim(),
              clientId: value.clientId.trim(),
              clientSecret: value.clientSecret || undefined,
              enabled: value.enabled,
              requireSso: value.requireSso,
              jit: value.jit,
              defaultRole: value.defaultRole,
              groupsClaim: value.groupsClaim.trim() || undefined,
            },
          }),
        );
        form.setFieldValue("clientSecret", "");
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "sso"] });
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  const remove = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/sso", { params: { path: { org } } })), {
    success: "Identity provider removed",
    invalidates: [[...keys.org(org), "sso"]],
    onSuccess: () => form.reset(),
  });
  return (
    <form
      method="post"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        clearServerErrors(form);
        void form.handleSubmit();
      }}
    >
      <FormSection
        title="Identity provider"
        description="Any OpenID Connect provider: Okta, Microsoft Entra ID, Google Workspace and others."
        actions={
          <>
            {connection && (
              <Confirm
                title="Remove the identity provider?"
                description="Members sign in with passwords again; their accounts and roles stay."
                action="Remove provider"
                onConfirm={() => remove.mutate(undefined)}
              >
                <Button type="button" variant="ghost" size="sm" className="mr-auto">
                  Remove
                </Button>
              </Confirm>
            )}
            <form.AppForm>
              <form.SubmitButton size="sm">Save</form.SubmitButton>
            </form.AppForm>
          </>
        }
      >
        {error && (
          <InlineAlert tone="bad" title="Not saved">
            {error}
          </InlineAlert>
        )}
        {connection && (
          <StatusBadge
            status={connection.enabled ? "active" : "paused"}
            label={connection.enabled ? "Signing members in" : "Off"}
          />
        )}
        <div className="flex flex-col gap-1.5">
          <span className="font-medium">Redirect URI</span>
          <CodeBlock code={settings.callbackUrl} wrap label="Copy redirect URI" />
          <p className="text-muted-foreground">Register it with your provider as the app's sign-in redirect.</p>
        </div>
        <form.AppField name="issuer">
          {(field) => (
            <field.TextField
              label="Issuer URL"
              placeholder="https://acme.okta.com"
              autoComplete="off"
              description="Its /.well-known/openid-configuration is read when you save."
            />
          )}
        </form.AppField>
        <div className="grid gap-4 sm:grid-cols-2">
          <form.AppField name="clientId">
            {(field) => <field.TextField label="Client ID" autoComplete="off" />}
          </form.AppField>
          <form.AppField name="clientSecret">
            {(field) => (
              <field.PasswordField
                label="Client secret"
                autoComplete="new-password"
                placeholder={connection ? "Stored; leave blank to keep" : undefined}
              />
            )}
          </form.AppField>
        </div>
        <div className="grid gap-4 sm:grid-cols-2">
          <form.Field name="defaultRole">
            {(field) => (
              <Field>
                <FieldLabel>Default role</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Role)}>
                  <SelectTrigger aria-label="Default role">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="admin">Admin</SelectItem>
                    <SelectItem value="member">Member</SelectItem>
                    <SelectItem value="viewer">Viewer</SelectItem>
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.AppField name="groupsClaim">
            {(field) => <field.TextField label="Groups claim" placeholder="groups" autoComplete="off" />}
          </form.AppField>
        </div>
        <form.AppField name="enabled">
          {(field) => (
            <field.SwitchField
              label="Sign members in with it"
              description="Shows up as Continue with SSO for addresses in your verified domains."
            />
          )}
        </form.AppField>
        <form.AppField name="jit">
          {(field) => (
            <field.SwitchField
              label="Create accounts on first sign-in"
              description="New people join in the default role, or as their groups say. Off: only invited people get in."
            />
          )}
        </form.AppField>
        <form.AppField name="requireSso">
          {(field) => (
            <field.SwitchField
              label="Require single sign-on"
              description="Addresses in your verified domains can no longer use a password, GitHub or Google. Owners keep their password as the way back in."
            />
          )}
        </form.AppField>
      </FormSection>
    </form>
  );
}

function Domains() {
  const { org } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: domains } = useSuspenseQuery(domainsQuery(org));
  const [domain, setDomain] = useState("");
  const [verifyError, setVerifyError] = useState<{ id: string; message: string }>();
  const invalidates = [[...keys.org(org), "domains"]];
  const add = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/domains", { params: { path: { org } }, body: { domain } })),
    { success: "Domain added; publish its TXT record next", invalidates, onSuccess: () => setDomain(""), inline: true },
  );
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
    { success: "Domain removed", invalidates },
  );
  const pending = domains.filter((d) => !d.verifiedAt);
  return (
    <Section
      id="domains"
      title="Domains"
      description="Prove your email domains with a DNS record. Only verified domains route sign-in to your provider or accept provisioned people."
    >
      <DataTable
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
                  <Button variant="outline" size="sm" disabled={verify.isPending} onClick={() => verify.mutate(d.id)}>
                    Verify
                  </Button>
                )}
                <Confirm
                  title={`Remove ${d.domain}?`}
                  description="Sign-in and provisioning stop accepting its addresses."
                  action="Remove domain"
                  onConfirm={() => remove.mutate(d.id)}
                >
                  <Button variant="ghost" size="icon-sm" aria-label={`Remove ${d.domain}`}>
                    <Trash2 />
                  </Button>
                </Confirm>
              </div>
            ),
          },
        ]}
        footerWhenEmpty
        footer={
          <form
            method="post"
            className="flex flex-wrap gap-2 border-t bg-sunken px-4 py-2.5"
            onSubmit={(event) => {
              event.preventDefault();
              if (domain.trim()) add.mutate(undefined);
            }}
          >
            <ActionError action={add} title="Domain not added" className="w-full" />
            <Input
              aria-label="Domain"
              placeholder="acme.com"
              value={domain}
              onChange={(e) => setDomain(e.target.value)}
              className="h-8 flex-1 bg-card"
            />
            <Button type="submit" variant="outline" size="sm" disabled={!domain.trim() || add.isPending}>
              <Plus /> Add domain
            </Button>
          </form>
        }
      />
      {pending.map((d) => (
        <div key={d.id} className="mt-3 flex flex-col gap-2 rounded-lg border bg-card p-4">
          <div>
            <span className="font-medium">Publish a TXT record for {d.domain}</span>
            <p className="text-muted-foreground">Then press Verify. DNS changes can take a few minutes to show.</p>
          </div>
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
        </div>
      ))}
    </Section>
  );
}

function GroupRoles() {
  const { org } = Route.useParams();
  const { data: mappings } = useSuspenseQuery(groupRolesQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [group, setGroup] = useState("");
  const [role, setRole] = useState<Role>("member");
  const [project, setProject] = useState("organization");
  const invalidates = [[...keys.org(org), "group-roles"]];
  const add = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/group-roles", {
          params: { path: { org } },
          body: { groupName: group.trim(), role, projectId: project === "organization" ? null : project },
        }),
      ),
    { success: "Group mapped", invalidates, onSuccess: () => setGroup(""), inline: true },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/group-roles/{id}", { params: { path: { org, id } } })),
    { success: "Mapping removed", invalidates },
  );
  const projectName = (id?: string | null) =>
    id ? (projects.find((p) => p.id === id)?.name ?? "Deleted project") : "Whole organization";
  return (
    <Section
      id="groups"
      title="Group roles"
      description="Your provider's groups decide each member's role: the highest organization role any of their groups grants, else the project roles, else the default role. Changes apply at each member's next sign-in or provisioning update; owners are left alone."
    >
      <DataTable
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
            cell: (m) => <span className="text-muted-foreground">{statusLabel(m.role)}</span>,
          },
          {
            id: "where",
            header: "In",
            hideBelow: "sm",
            cell: (m) => <span className="truncate text-muted-foreground">{projectName(m.projectId)}</span>,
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
        footerWhenEmpty
        footer={
          <form
            method="post"
            className="flex flex-wrap gap-2 border-t bg-sunken px-4 py-2.5"
            onSubmit={(event) => {
              event.preventDefault();
              if (group.trim()) add.mutate(undefined);
            }}
          >
            <ActionError action={add} title="Group not mapped" className="w-full" />
            <Input
              aria-label="Group name"
              placeholder="Group, as the provider names it"
              value={group}
              onChange={(e) => setGroup(e.target.value)}
              className="h-8 min-w-48 flex-1 bg-card"
            />
            <Select value={role} onValueChange={(v) => setRole(v as Role)}>
              <SelectTrigger size="sm" aria-label="Role" className="w-28 bg-card">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="admin">Admin</SelectItem>
                <SelectItem value="member">Member</SelectItem>
                <SelectItem value="viewer">Viewer</SelectItem>
              </SelectContent>
            </Select>
            <Select value={project} onValueChange={setProject}>
              <SelectTrigger size="sm" aria-label="Where the role applies" className="w-44 bg-card">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="organization">Whole organization</SelectItem>
                {projects.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name} only
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button type="submit" variant="outline" size="sm" disabled={!group.trim() || add.isPending}>
              <Plus /> Map group
            </Button>
          </form>
        }
      />
    </Section>
  );
}

function Provisioning() {
  const { org } = Route.useParams();
  const { data: tokens } = useSuspenseQuery(scimTokensQuery(org));
  const [name, setName] = useState("");
  const [created, setCreated] = useState<Schemas["ScimTokenCreated"]>();
  const invalidates = [[...keys.org(org), "scim-tokens"]];
  const create = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/scim-tokens", { params: { path: { org } }, body: { name } })),
    {
      invalidates,
      onSuccess: (token) => {
        setCreated(token);
        setName("");
      },
      inline: true,
    },
  );
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/scim-tokens/{id}", { params: { path: { org, id } } })),
    { success: "Token revoked", invalidates },
  );
  return (
    <Section
      id="scim"
      title="Provisioning (SCIM)"
      description="Your provider adds, suspends and removes members and keeps groups in sync. Suspending or removing someone ends their sessions and revokes the API keys they made here."
    >
      {created && (
        <div className="mb-3 flex flex-col gap-3">
          <SecretReveal title={`SCIM token for ${created.token.name}`} value={created.secret} />
          <div className="flex flex-col gap-1">
            <span className="type-label text-faint">SCIM base URL</span>
            <CodeBlock code={created.baseUrl} wrap label="Copy base URL" />
          </div>
        </div>
      )}
      <DataTable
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
              <Confirm
                title={`Revoke ${t.name}?`}
                description="Provisioning with it stops at once."
                action="Revoke token"
                onConfirm={() => revoke.mutate(t.id)}
              >
                <Button variant="ghost" size="icon-sm" aria-label={`Revoke ${t.name}`}>
                  <Trash2 />
                </Button>
              </Confirm>
            ),
          },
        ]}
        footerWhenEmpty
        footer={
          <form
            method="post"
            className="flex flex-wrap gap-2 border-t bg-sunken px-4 py-2.5"
            onSubmit={(event) => {
              event.preventDefault();
              if (name.trim()) create.mutate(undefined);
            }}
          >
            <ActionError action={create} title="Token not created" className="w-full" />
            <Input
              aria-label="Token name"
              placeholder="Okta"
              value={name}
              onChange={(e) => setName(e.target.value)}
              className="h-8 flex-1 bg-card"
            />
            <Button type="submit" variant="outline" size="sm" disabled={!name.trim() || create.isPending}>
              <Plus /> Create token
            </Button>
          </form>
        }
      />
    </Section>
  );
}
