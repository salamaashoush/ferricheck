import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { useRef, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, orgQuery, ssoQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import {
  FormSection,
  clearServerErrors,
  placeError,
  retireServerError,
  sectionErrorCount,
  useAppForm,
} from "#/components/app/form";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { RadioCards } from "#/components/app/radio-cards";
import { Textarea } from "#/components/ui/textarea";

type Role = Schemas["Role"];
type Protocol = Schemas["SsoProtocol"];

export const Route = createFileRoute("/_app/$org/settings/sso/provider")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (organization.can.includes("sso.manage")) await context.queryClient.ensureQueryData(ssoQuery(params.org));
  },
  staticData: { crumb: "Identity provider" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: IdentityProvider,
});

type ProviderValues = {
  protocol: Protocol;
  samlMetadataUrl: string;
  samlMetadataXml: string;
  samlEmailAttribute: string;
  samlNameAttribute: string;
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
    protocol: connection?.protocol ?? "oidc",
    samlMetadataUrl: connection?.samlMetadataUrl ?? "",
    samlMetadataXml: "",
    samlEmailAttribute: connection?.samlEmailAttribute ?? "",
    samlNameAttribute: connection?.samlNameAttribute ?? "",
    issuer: connection?.protocol === "oidc" ? (connection.issuer ?? "") : "",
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
        if (value.protocol === "oidc") {
          if (!value.issuer.trim()) fields.issuer = "The issuer URL from your provider.";
          if (!value.clientId.trim()) fields.clientId = "The client ID of the app you registered.";
          if (connection?.protocol !== "oidc" && !value.clientSecret)
            fields.clientSecret = "The client secret of that app.";
        } else if (!value.samlMetadataUrl.trim() && !value.samlMetadataXml.trim() && connection?.protocol !== "saml") {
          fields.samlMetadataUrl = "Your provider's metadata URL, or upload its metadata below.";
        }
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
              protocol: value.protocol,
              ...(value.protocol === "oidc"
                ? {
                    issuer: value.issuer.trim(),
                    clientId: value.clientId.trim(),
                    clientSecret: value.clientSecret || undefined,
                  }
                : {
                    samlMetadataUrl: value.samlMetadataUrl.trim() || undefined,
                    samlMetadataXml: value.samlMetadataXml.trim() || undefined,
                    samlEmailAttribute: value.samlEmailAttribute.trim() || undefined,
                    samlNameAttribute: value.samlNameAttribute.trim() || undefined,
                  }),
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
  const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
  const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  const dirty = JSON.stringify(values) !== JSON.stringify(defaultValues);
  const roleLabel = values.defaultRole.charAt(0).toUpperCase() + values.defaultRole.slice(1);
  return (
    <>
      <PageHeader
        title="Identity provider"
        description="Any OpenID Connect or SAML 2.0 provider: Okta, Microsoft Entra ID, Google Workspace, ADFS, Keycloak and others."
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
          title="Protocol"
          description="How your provider signs people in to ferricheck."
          collapsible
          defaultOpen={true}
          summary={[values.protocol === "saml" ? "SAML 2.0" : "OpenID Connect"]}
          invalid={sectionErrorCount(fieldMeta, ["protocol"])}
          expandSignal={submissionAttempts}
        >
          <form.Field name="protocol">
            {(field) => (
              <RadioCards
                legend="Protocol"
                name="sso-protocol"
                columns={2}
                value={field.state.value}
                onValueChange={field.handleChange}
                options={[
                  {
                    value: "oidc",
                    title: "OpenID Connect",
                    description: "An app with an issuer, client ID and secret.",
                  },
                  { value: "saml", title: "SAML 2.0", description: "Signed assertions, set up from metadata." },
                ]}
              />
            )}
          </form.Field>
        </FormSection>
        {values.protocol === "saml" ? (
          <FormSection
            key="connection-saml"
            title="Connection"
            description="Add ferricheck to your provider as a SAML application, then give its metadata here. Assertions must be signed."
            collapsible
            defaultOpen={true}
            summary={[
              values.samlMetadataUrl.trim()
                ? "Metadata URL"
                : values.samlMetadataXml.trim()
                  ? "Metadata XML pasted"
                  : connection?.protocol === "saml"
                    ? "Metadata stored"
                    : "Metadata required",
              values.samlEmailAttribute.trim() ? `Email: ${values.samlEmailAttribute.trim()}` : false,
              values.samlNameAttribute.trim() ? `Name: ${values.samlNameAttribute.trim()}` : false,
            ]}
            invalid={sectionErrorCount(fieldMeta, [
              "samlMetadataUrl",
              "samlMetadataXml",
              "samlEmailAttribute",
              "samlNameAttribute",
            ])}
            expandSignal={submissionAttempts}
          >
            <div className="flex flex-col gap-1.5">
              <span className="font-medium">Service provider metadata</span>
              <CodeBlock code={settings.saml.metadataUrl} wrap label="Copy metadata URL" />
              <p className="text-muted-foreground">Most providers import it. It is also the entity ID.</p>
            </div>
            <div className="flex flex-col gap-1.5">
              <span className="font-medium">Assertion consumer service (HTTP-POST)</span>
              <CodeBlock code={settings.saml.acsUrl} wrap label="Copy ACS URL" />
            </div>
            <form.AppField name="samlMetadataUrl">
              {(field) => (
                <field.TextField
                  label="Provider metadata URL"
                  placeholder="https://idp.example.com/metadata"
                  autoComplete="off"
                  description="Read when you save. Or leave it empty and paste the metadata below."
                />
              )}
            </form.AppField>
            <form.Field name="samlMetadataXml">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="saml-metadata">Provider metadata</FieldLabel>
                  <Textarea
                    id="saml-metadata"
                    rows={5}
                    className="font-mono type-meta"
                    placeholder={
                      connection?.protocol === "saml"
                        ? "Stored; paste new metadata to replace it"
                        : "<EntityDescriptor …"
                    }
                    value={field.state.value}
                    onChange={(event) => field.handleChange(event.target.value)}
                  />
                </Field>
              )}
            </form.Field>
            <div className="grid gap-4 sm:grid-cols-2">
              <form.AppField name="samlEmailAttribute">
                {(field) => (
                  <field.TextField
                    label="Email attribute"
                    placeholder="email"
                    autoComplete="off"
                    description="Empty: the NameID is the address."
                  />
                )}
              </form.AppField>
              <form.AppField name="samlNameAttribute">
                {(field) => <field.TextField label="Name attribute" placeholder="displayName" autoComplete="off" />}
              </form.AppField>
            </div>
          </FormSection>
        ) : (
          <FormSection
            key="connection-oidc"
            title="Connection"
            description="Register an app with your provider, then copy its issuer and credentials here."
            collapsible
            defaultOpen={true}
            summary={[
              values.issuer.trim() || "Issuer required",
              values.clientId.trim() ? `Client: ${values.clientId.trim()}` : "Client ID required",
              values.clientSecret ? "New secret entered" : connection?.protocol === "oidc" ? "Secret stored" : false,
            ]}
            invalid={sectionErrorCount(fieldMeta, ["issuer", "clientId", "clientSecret"])}
            expandSignal={submissionAttempts}
          >
            <div className="flex flex-col gap-1.5">
              <span className="font-medium">Redirect URI</span>
              <CodeBlock code={settings.callbackUrl} wrap label="Copy redirect URI" />
              <p className="text-muted-foreground">
                Register it with your provider as the app&apos;s sign-in redirect.
              </p>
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
                    placeholder={connection?.protocol === "oidc" ? "Stored; leave blank to keep" : undefined}
                  />
                )}
              </form.AppField>
            </div>
          </FormSection>
        )}
        <FormSection
          title="Roles"
          description="The role new people join in, and the claim or attribute that lists their groups for Group roles."
          collapsible
          defaultOpen={true}
          summary={[
            `Default: ${roleLabel}`,
            values.groupsClaim.trim()
              ? `${values.protocol === "saml" ? "Groups attr" : "Groups claim"}: ${values.groupsClaim.trim()}`
              : "No groups mapping",
          ]}
          invalid={sectionErrorCount(fieldMeta, ["defaultRole", "groupsClaim"])}
          expandSignal={submissionAttempts}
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
              {(field) => (
                <field.TextField
                  label={values.protocol === "saml" ? "Groups attribute" : "Groups claim"}
                  placeholder="groups"
                  autoComplete="off"
                />
              )}
            </form.AppField>
          </div>
        </FormSection>
        <FormSection
          title="Sign-in"
          description="Who signs in through the provider, and who may still use a password."
          collapsible
          defaultOpen={true}
          summary={[
            values.enabled ? "Enabled" : "Off",
            values.jit ? "Auto-create accounts" : "Invited only",
            values.requireSso ? "SSO required" : "Password allowed",
          ]}
          invalid={sectionErrorCount(fieldMeta, ["enabled", "jit", "requireSso"])}
          expandSignal={submissionAttempts}
        >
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
