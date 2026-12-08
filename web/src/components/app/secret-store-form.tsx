import { useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { ApiError, api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery, tunnelsQuery } from "#/api/queries";
import { FormSection } from "#/components/app/form";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import { ActionError } from "#/components/app/inline-alert";
import { PROVIDER } from "#/components/app/secret-stores";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";

type Store = Schemas["SecretStore"];
type Config = Schemas["StoreConfig"];
type Provider = Config["provider"];

type Setting = {
  key: string;
  label: string;
  placeholder: string;
  hint: string;
  optional?: boolean;
};

/** Where each provider is, in the order its own console asks for it. */
const SETTINGS: Record<Provider, Setting[]> = {
  vault: [
    { key: "address", label: "Address", placeholder: "https://vault.example.com:8200", hint: "Where Vault answers." },
    {
      key: "mount",
      label: "KV mount",
      placeholder: "secret",
      hint: "The KV version 2 engine's mount.",
      optional: true,
    },
    {
      key: "role",
      label: "JWT role",
      placeholder: "ferricheck",
      hint: "The role of Vault's JWT auth method that trusts ferricheck. Leave empty to sign in with a token instead.",
      optional: true,
    },
    {
      key: "authPath",
      label: "JWT auth path",
      placeholder: "jwt",
      hint: "Where the JWT auth method is mounted.",
      optional: true,
    },
    { key: "namespace", label: "Namespace", placeholder: "admin/web", hint: "Vault Enterprise only.", optional: true },
  ],
  aws: [
    { key: "region", label: "Region", placeholder: "eu-west-1", hint: "Where the secrets are." },
    {
      key: "roleArn",
      label: "Role ARN",
      placeholder: "arn:aws:iam::123456789012:role/ferricheck",
      hint: "The role ferricheck assumes; its trust policy is shown once the store is saved.",
    },
    {
      key: "endpoint",
      label: "Secrets Manager endpoint",
      placeholder: "https://vpce-0abc.secretsmanager.eu-west-1.vpce.amazonaws.com",
      hint: "A VPC endpoint, say. The region's own by default.",
      optional: true,
    },
    {
      key: "stsEndpoint",
      label: "STS endpoint",
      placeholder: "https://sts.eu-west-1.amazonaws.com",
      hint: "The region's own by default.",
      optional: true,
    },
  ],
  gcp: [
    {
      key: "workloadProvider",
      label: "Workload identity provider",
      placeholder: "projects/123456789012/locations/global/workloadIdentityPools/ferricheck/providers/ferricheck",
      hint: "The pool provider that trusts ferricheck's issuer.",
    },
    { key: "project", label: "Project", placeholder: "acme-prod", hint: "The project a secret's bare name is in." },
    {
      key: "serviceAccount",
      label: "Service account",
      placeholder: "ferricheck@acme-prod.iam.gserviceaccount.com",
      hint: "One the federated identity acts as. Leave empty when the identity itself may read the secrets.",
      optional: true,
    },
    {
      key: "endpoint",
      label: "Secret Manager endpoint",
      placeholder: "https://secretmanager.europe-west1.rep.googleapis.com",
      hint: "A regional endpoint, say.",
      optional: true,
    },
    {
      key: "stsEndpoint",
      label: "Security Token Service endpoint",
      placeholder: "https://sts.googleapis.com",
      hint: "Google's own by default.",
      optional: true,
    },
    {
      key: "iamEndpoint",
      label: "IAM Credentials endpoint",
      placeholder: "https://iamcredentials.googleapis.com",
      hint: "Google's own by default.",
      optional: true,
    },
  ],
  azure: [
    {
      key: "vaultUrl",
      label: "Vault URL",
      placeholder: "https://acme.vault.azure.net",
      hint: "The key vault's own address.",
    },
    {
      key: "tenantId",
      label: "Tenant",
      placeholder: "acme.onmicrosoft.com",
      hint: "The Microsoft Entra tenant, by id or domain.",
    },
    {
      key: "clientId",
      label: "Client id",
      placeholder: "00000000-0000-0000-0000-000000000000",
      hint: "The application whose federated credential trusts ferricheck.",
    },
    {
      key: "authorityHost",
      label: "Authority",
      placeholder: "https://login.microsoftonline.com",
      hint: "A national cloud's, say.",
      optional: true,
    },
  ],
  onepassword: [
    {
      key: "address",
      label: "Connect server",
      placeholder: "https://connect.example.com",
      hint: "Where your 1Password Connect server answers.",
    },
  ],
};

const PROVIDERS: Provider[] = ["vault", "aws", "gcp", "azure", "onepassword"];

/** Whether ferricheck signs in with a kept token: 1Password always, Vault without a role. */
const takesToken = (provider: Provider, settings: Record<string, string>) =>
  provider === "onepassword" || (provider === "vault" && !settings.role?.trim());

type Draft = {
  name: string;
  provider: Provider;
  settings: Record<string, string>;
  token: string;
  dropToken: boolean;
  tunnelId: string;
  caCertificate: string;
  cacheSeconds: string;
  projects: string[];
};

export function draftOf(store?: Store): Draft {
  const settings: Record<string, string> = {};
  if (store) {
    for (const [key, value] of Object.entries(store.config)) {
      if (key !== "provider" && typeof value === "string") settings[key] = value;
    }
  } else {
    settings.role = "ferricheck";
  }
  return {
    name: store?.name ?? "",
    provider: store?.config.provider ?? "vault",
    settings,
    token: "",
    dropToken: false,
    tunnelId: store?.tunnel?.id ?? "",
    caCertificate: store?.caCertificate ?? "",
    cacheSeconds: String(store?.cacheSeconds ?? 300),
    projects: (store?.projects ?? []).map((project) => project.id).sort(),
  };
}

/**
 * The provider's settings as the API takes them, an empty optional one left
 * out. A required one is never empty here: Save waits for every one.
 */
function configOf(draft: Draft): Config {
  const value = (key: string) => draft.settings[key]?.trim() ?? "";
  const optional = (key: string) => value(key) || undefined;
  switch (draft.provider) {
    case "vault":
      return {
        provider: "vault",
        address: value("address"),
        mount: optional("mount"),
        role: optional("role"),
        authPath: optional("authPath"),
        namespace: optional("namespace"),
      };
    case "aws":
      return {
        provider: "aws",
        region: value("region"),
        roleArn: value("roleArn"),
        endpoint: optional("endpoint"),
        stsEndpoint: optional("stsEndpoint"),
      };
    case "gcp":
      return {
        provider: "gcp",
        workloadProvider: value("workloadProvider"),
        project: value("project"),
        serviceAccount: optional("serviceAccount"),
        endpoint: optional("endpoint"),
        stsEndpoint: optional("stsEndpoint"),
        iamEndpoint: optional("iamEndpoint"),
      };
    case "azure":
      return {
        provider: "azure",
        vaultUrl: value("vaultUrl"),
        tenantId: value("tenantId"),
        clientId: value("clientId"),
        authorityHost: optional("authorityHost"),
      };
    case "onepassword":
      return { provider: "onepassword", address: value("address") };
  }
}

/** Adds a store, or changes one: where it is, how it is reached, and how ferricheck signs in. */
export function StoreForm({ org, store }: { org: string; store?: Store }) {
  const navigate = useNavigate();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: tunnels } = useSuspenseQuery(tunnelsQuery(org, null));
  const [initial] = useState<Draft>(() => draftOf(store));
  const [draft, setDraft] = useState<Draft>(initial);
  const [submitCount, setSubmitCount] = useState(0);
  const saved = useRef(false);
  const dirty = JSON.stringify(draft) !== JSON.stringify(initial);
  const set = (change: Partial<Draft>) => setDraft((current) => ({ ...current, ...change }));
  const setSetting = (key: string, value: string) => set({ settings: { ...draft.settings, [key]: value } });
  const back = (id?: string) =>
    navigate({ to: "/$org/variables/stores", params: { org }, search: id ? { store: id } : {} });
  const standing = tunnels.filter((tunnel) => !tunnel.ephemeral && !tunnel.closedAt);
  const projectName = (slug: string) => projects.find((p) => p.slug === slug)?.name ?? slug;
  const tunnel = standing.find((t) => t.id === draft.tunnelId);
  const token = takesToken(draft.provider, draft.settings);
  // A kept token is sent only where it was given for, so moving the store takes it again.
  const moved =
    (draft.settings.address?.trim() ?? "") !== (initial.settings.address?.trim() ?? "") ||
    draft.tunnelId !== initial.tunnelId ||
    draft.caCertificate.trim() !== initial.caCertificate.trim();
  const retype = Boolean(store?.hasToken) && token && moved;
  const cache = Number(draft.cacheSeconds);
  const toggleProject = (id: string, on: boolean) =>
    set({ projects: on ? [...draft.projects, id].sort() : draft.projects.filter((chosen) => chosen !== id) });
  const save = useAction(
    () => {
      const shared = {
        config: configOf(draft),
        tunnelId: draft.tunnelId || null,
        caCertificate: draft.caCertificate.trim() || null,
        cacheSeconds: Number.isFinite(cache) ? cache : null,
        projects: draft.projects,
      };
      if (store) {
        // A typed token replaces the kept one; an empty one forgets it, when it is dropped or no longer used.
        const forget = store.hasToken && (draft.dropToken || !token);
        return unwrap(
          api.PATCH("/api/v1/orgs/{org}/secret-stores/{id}", {
            params: { path: { org, id: store.id } },
            body: { ...shared, token: draft.token || (forget ? "" : null) },
          }),
        );
      }
      return unwrap(
        api.POST("/api/v1/orgs/{org}/secret-stores", {
          params: { path: { org } },
          body: { ...shared, name: draft.name, token: token && draft.token ? draft.token : null },
        }),
      );
    },
    {
      success: (record) => (store ? `Store ${record.name} saved` : `Store ${record.name} added`),
      invalidates: [[...keys.org(org), "variables", "stores"]],
      inline: true,
      onSuccess: (result) => {
        saved.current = true;
        void back(result.id);
      },
    },
  );
  const missing =
    !draft.name.trim() ||
    SETTINGS[draft.provider].some((setting) => !setting.optional && !draft.settings[setting.key]?.trim()) ||
    (token && !draft.token && (retype || !(store?.hasToken && !draft.dropToken)));
  const errorField = save.error instanceof ApiError ? save.error.field : undefined;
  const fieldMatches = (prefixes: readonly string[]) =>
    Boolean(
      errorField &&
      prefixes.some((f) => errorField === f || errorField.startsWith(`${f}.`) || errorField.startsWith(`${f}[`)),
    );
  const wherePrimary =
    draft.provider === "vault" || draft.provider === "onepassword"
      ? draft.settings.address?.trim()
      : draft.provider === "aws"
        ? draft.settings.region?.trim()
        : draft.provider === "gcp"
          ? draft.settings.project?.trim()
          : draft.settings.vaultUrl?.trim();
  const whereConfigured = SETTINGS[draft.provider].filter((s) => draft.settings[s.key]?.trim()).length;
  const cacheSummary =
    draft.cacheSeconds.trim() === "0"
      ? "No caching"
      : Number.isFinite(cache) && draft.cacheSeconds.trim() !== ""
        ? `Cache ${cache} s`
        : "Default cache";
  return (
    <form
      method="post"
      aria-label={store ? `Edit ${store.name}` : "New secret store"}
      onSubmit={(event) => {
        event.preventDefault();
        setSubmitCount((n) => n + 1);
        save.mutate(undefined);
      }}
    >
      <ActionError action={save} title={store ? "Store not saved" : "Store not added"} className="mb-6" />
      <FormSection
        title="Store"
        description="Secrets name the store and where in it their value is, such as web/stripe#api_key."
        collapsible
        defaultOpen={true}
        summary={[draft.name.trim() || "Unnamed", PROVIDER[draft.provider]]}
        invalid={fieldMatches(["name", "provider"])}
        expandSignal={submitCount}
      >
        <div className="grid gap-4 sm:grid-cols-2">
          <Field>
            <FieldLabel htmlFor="store-name">Name</FieldLabel>
            <Input
              id="store-name"
              className="font-mono"
              value={draft.name}
              placeholder="vault-prod"
              disabled={Boolean(store)}
              autoComplete="off"
              spellCheck={false}
              onChange={(e) => set({ name: e.target.value.toLowerCase().replace(/[^a-z0-9_-]/g, "-") })}
            />
            <FieldDescription>{store ? "Secrets name it by this; it stays." : "How secrets name it."}</FieldDescription>
          </Field>
          <Field>
            <FieldLabel htmlFor="store-provider">Provider</FieldLabel>
            <Select
              value={draft.provider}
              disabled={Boolean(store)}
              onValueChange={(value) =>
                set({
                  provider: value as Provider,
                  settings: value === "vault" ? { role: "ferricheck" } : {},
                  token: "",
                })
              }
            >
              <SelectTrigger id="store-provider" aria-label="Provider">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {PROVIDERS.map((provider) => (
                  <SelectItem key={provider} value={provider}>
                    {PROVIDER[provider]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        </div>
      </FormSection>
      <FormSection
        title="Where"
        description={`Where ${PROVIDER[draft.provider]} is, and the identity ferricheck uses there.`}
        collapsible
        defaultOpen={true}
        summary={[
          wherePrimary || "Not configured",
          whereConfigured > 0 ? `${whereConfigured} of ${SETTINGS[draft.provider].length} fields` : false,
        ]}
        invalid={fieldMatches(["config", ...SETTINGS[draft.provider].map((s) => s.key)])}
        expandSignal={submitCount}
      >
        {SETTINGS[draft.provider].map((setting) => (
          <Field key={`${draft.provider}-${setting.key}`}>
            <FieldLabel htmlFor={`store-${setting.key}`}>
              {setting.label}
              {setting.optional && <span className="font-normal text-faint">(optional)</span>}
            </FieldLabel>
            <Input
              id={`store-${setting.key}`}
              className="font-mono"
              value={draft.settings[setting.key] ?? ""}
              placeholder={setting.placeholder}
              autoComplete="off"
              spellCheck={false}
              onChange={(e) => setSetting(setting.key, e.target.value)}
            />
            <FieldDescription>{setting.hint}</FieldDescription>
          </Field>
        ))}
      </FormSection>
      <FormSection
        title="Signing in"
        description={
          token
            ? "ferricheck signs in with a token kept for this store, encrypted and never shown again."
            : "ferricheck signs a short-lived token for each read, which the store's trust setup accepts. No credential is kept; the setup to copy is shown once the store is saved."
        }
        collapsible
        defaultOpen={true}
        summary={
          token
            ? [
                draft.provider === "onepassword" ? "Connect token" : "Vault token",
                draft.token ? "New token entered" : store?.hasToken && !retype ? "Token kept" : "Token required",
              ]
            : ["Short-lived OIDC token", store?.hasToken && draft.dropToken ? "Forgetting old token" : false]
        }
        invalid={fieldMatches(["token"])}
        expandSignal={submitCount}
      >
        {token ? (
          <Field>
            <FieldLabel htmlFor="store-token">
              {draft.provider === "onepassword" ? "Connect token" : "Vault token"}
            </FieldLabel>
            <Input
              id="store-token"
              type="password"
              value={draft.token}
              autoComplete="off"
              placeholder={
                retype ? "Type it again" : store?.hasToken ? "Kept; type a new one to replace it" : undefined
              }
              onChange={(e) => set({ token: e.target.value })}
            />
            <FieldDescription>
              {retype
                ? "The store is somewhere else now, and the kept token goes only where it was given for: type it again."
                : draft.provider === "onepassword"
                  ? "An access token of the Connect server, for the vaults these secrets are in."
                  : "Only for a Vault that cannot trust ferricheck's tokens."}
            </FieldDescription>
          </Field>
        ) : (
          store?.hasToken && (
            <div className="flex items-center gap-3">
              <Checkbox
                id="store-drop-token"
                checked={draft.dropToken}
                onCheckedChange={(checked) => set({ dropToken: checked === true })}
              />
              <label htmlFor="store-drop-token">Forget the token kept for this store</label>
            </div>
          )
        )}
      </FormSection>
      <FormSection
        title="Projects"
        description="Whose secrets may read from this store. It reads anything its identity reaches, so share it only with the projects that belong there. The organization's own secrets read from it either way, in every project."
        collapsible
        defaultOpen={true}
        summary={[
          draft.projects.length === 0
            ? "Organization secrets only"
            : draft.projects.length === 1
              ? "1 project"
              : `${draft.projects.length} projects`,
        ]}
        invalid={fieldMatches(["projects"])}
        expandSignal={submitCount}
      >
        <FieldSet>
          <FieldLegend variant="label">Shared with</FieldLegend>
          <div className="flex flex-col divide-y rounded-md border">
            {projects.map((project) => (
              <label
                key={project.id}
                htmlFor={`store-project-${project.id}`}
                className="flex h-11 cursor-pointer items-center gap-3 px-3"
              >
                <Checkbox
                  id={`store-project-${project.id}`}
                  checked={draft.projects.includes(project.id)}
                  onCheckedChange={(checked) => toggleProject(project.id, checked === true)}
                />
                <span className="min-w-0 flex-1 truncate">{project.name}</span>
                {project.archivedAt && <Badge variant="outline">Archived</Badge>}
              </label>
            ))}
          </div>
          <FieldDescription>
            {draft.projects.length === 0
              ? "With none ticked, only the organization's own secrets read from it."
              : "A project left out stops reading from the store at its next run."}
          </FieldDescription>
        </FieldSet>
      </FormSection>
      <FormSection
        title="Network"
        description="A store on a private network is reached through one of a project's tunnels, and then only that project's secrets read from it."
        collapsible
        defaultOpen={true}
        summary={[
          tunnel ? `Tunnel: ${tunnel.name}` : "Over the internet",
          draft.caCertificate.trim() ? "Custom CA" : false,
        ]}
        invalid={fieldMatches(["tunnelId", "tunnel_id", "caCertificate", "ca_certificate"])}
        expandSignal={submitCount}
      >
        <Field>
          <FieldLabel>Reached</FieldLabel>
          {standing.length > 0 ? (
            <SegmentedControl
              label="Reached"
              size="sm"
              value={draft.tunnelId ? "tunnel" : "direct"}
              onChange={(value) => set({ tunnelId: value === "tunnel" ? standing[0]!.id : "" })}
              items={[
                { value: "direct", label: "Over the internet" },
                { value: "tunnel", label: "Through a tunnel" },
              ]}
            />
          ) : (
            <FieldDescription>
              Over the internet. No project has a tunnel yet; add one under a project's Tunnels.
            </FieldDescription>
          )}
        </Field>
        {draft.tunnelId && (
          <Field>
            <FieldLabel htmlFor="store-tunnel">Tunnel</FieldLabel>
            <Select value={draft.tunnelId} onValueChange={(tunnelId) => set({ tunnelId })}>
              <SelectTrigger id="store-tunnel" className="sm:w-80">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {standing.map((t) => (
                  <SelectItem key={t.id} value={t.id}>
                    <span className="font-mono">{t.name}</span>
                    <span className="text-muted-foreground">{projectName(t.projectSlug)}</span>
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {tunnel && (
              <FieldDescription>
                Only {projectName(tunnel.projectSlug)}'s secrets can read from this store. The store's address must be
                in the tunnel's allowlist.
              </FieldDescription>
            )}
          </Field>
        )}
        <Field>
          <FieldLabel htmlFor="store-ca">
            Certificate authority <span className="font-normal text-faint">(optional)</span>
          </FieldLabel>
          <Textarea
            id="store-ca"
            className="max-h-48 font-mono type-meta"
            value={draft.caCertificate}
            placeholder="-----BEGIN CERTIFICATE-----"
            spellCheck={false}
            onChange={(e) => set({ caCertificate: e.target.value })}
          />
          <FieldDescription>
            PEM, when the store's certificate is signed by your own authority rather than a public one.
          </FieldDescription>
        </Field>
      </FormSection>
      <FormSection
        title="Reading"
        description="A value read is reused for a while, so a check every minute does not ask every minute."
        collapsible
        defaultOpen={initial.cacheSeconds !== "300"}
        summary={[cacheSummary]}
        invalid={fieldMatches(["cacheSeconds", "cache_seconds"])}
        expandSignal={submitCount}
      >
        <Field>
          <FieldLabel htmlFor="store-cache">Kept in memory for</FieldLabel>
          <div className="flex items-center gap-2">
            <Input
              id="store-cache"
              type="number"
              min={0}
              max={3600}
              className="w-28 tabular-nums"
              value={draft.cacheSeconds}
              onChange={(e) => set({ cacheSeconds: e.target.value })}
            />
            <span className="text-muted-foreground">seconds</span>
          </div>
          <FieldDescription>
            0 reads it every time. A change in the store reaches checks within this time.
          </FieldDescription>
        </Field>
      </FormSection>
      <ActionBar dirty={dirty}>
        <Button type="button" variant="outline" onClick={() => void back(store?.id)}>
          Cancel
        </Button>
        <Button type="submit" disabled={save.isPending || Boolean(missing)} aria-busy={save.isPending || undefined}>
          {save.isPending && <Spinner />}
          {store ? "Save store" : "Add store"}
        </Button>
      </ActionBar>
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description={
          store ? "The changes to this store are lost if you leave now." : "The store you started is not added."
        }
      />
    </form>
  );
}
