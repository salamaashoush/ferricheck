import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { useRef, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, orgQuery, ssoQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { FormSection, clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";

type Role = Schemas["Role"];

export const Route = createFileRoute("/_app/$org/settings/sso/provider")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (organization.can.includes("sso.manage")) await context.queryClient.ensureQueryData(ssoQuery(params.org));
  },
  staticData: { crumb: "Identity provider" },
  head: () => ({ meta: [{ title: "Identity provider · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: IdentityProvider,
});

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

function IdentityProvider() {
  const { org } = Route.useParams();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  if (!organization.can.includes("sso.manage")) {
    return (
      <>
        <PageHeader title="Identity provider" />
        <InlineAlert title="Only owners and admins manage single sign-on" />
      </>
    );
  }
  return <ProviderForm />;
}

function ProviderForm() {
  const { org } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: settings } = useSuspenseQuery(ssoQuery(org));
  const connection = settings.connection;
  const [error, setError] = useState<string>();
  const saved = useRef(false);
  const defaultValues: ProviderValues = {
    issuer: connection?.issuer ?? "",
    clientId: connection?.clientId ?? "",
    clientSecret: "",
    enabled: connection?.enabled ?? true,
    requireSso: connection?.requireSso ?? false,
    jit: connection?.jit ?? true,
    defaultRole: (connection?.defaultRole ?? "member") as Role,
    groupsClaim: connection?.groupsClaim ?? "groups",
  };
  const back = () => navigate({ to: "/$org/settings/sso", params: { org } });
  const form = useAppForm({
    defaultValues,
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
        saved.current = true;
        toast.success("Identity provider saved");
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "sso"] });
        await back();
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  const values = useStore(form.store, (state) => state.values);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  const dirty = JSON.stringify(values) !== JSON.stringify(defaultValues);
  return (
    <>
      <PageHeader
        title="Identity provider"
        description="Any OpenID Connect provider: Okta, Microsoft Entra ID, Google Workspace and others."
        meta={
          connection
            ? [
                <StatusBadge
                  key="status"
                  status={connection.enabled ? "active" : "paused"}
                  label={connection.enabled ? "Signing members in" : "Off"}
                />,
              ]
            : undefined
        }
      />
      <form
        method="post"
        noValidate
        aria-label="Identity provider"
        onSubmit={(event) => {
          event.preventDefault();
          clearServerErrors(form);
          void form.handleSubmit();
        }}
      >
        {error && (
          <InlineAlert tone="bad" title="Not saved" className="mb-6">
            {error}
          </InlineAlert>
        )}
        <FormSection
          title="Connection"
          description="Register an app with your provider, then copy its issuer and credentials here."
        >
          <div className="flex flex-col gap-1.5">
            <span className="font-medium">Redirect URI</span>
            <CodeBlock code={settings.callbackUrl} wrap label="Copy redirect URI" />
            <p className="text-muted-foreground">Register it with your provider as the app&apos;s sign-in redirect.</p>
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
        </FormSection>
        <FormSection
          title="Roles"
          description="The role new people join in, and the claim that lists their groups for Group roles."
        >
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
                      <SelectItem value="guest">Guest</SelectItem>
                    </SelectContent>
                  </Select>
                </Field>
              )}
            </form.Field>
            <form.AppField name="groupsClaim">
              {(field) => <field.TextField label="Groups claim" placeholder="groups" autoComplete="off" />}
            </form.AppField>
          </div>
        </FormSection>
        <FormSection title="Sign-in" description="Who signs in through the provider, and who may still use a password.">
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
        <ActionBar dirty={dirty}>
          <Button type="button" variant="outline" onClick={() => void back()}>
            Cancel
          </Button>
          <Button type="submit" disabled={submitting} aria-busy={submitting || undefined}>
            {submitting && <Spinner />}
            {connection ? "Save provider" : "Add provider"}
          </Button>
        </ActionBar>
        <LeaveGuard
          shouldBlock={() => dirty && !saved.current}
          description={
            connection
              ? "The changes to the identity provider are lost if you leave now."
              : "The identity provider you started is not added."
          }
        />
      </form>
    </>
  );
}
