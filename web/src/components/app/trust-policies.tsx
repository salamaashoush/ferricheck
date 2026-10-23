import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Plus, ShieldCheck, Trash2, X } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, trustPoliciesQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Section } from "#/components/app/page";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { SCOPE_GROUPS } from "#/lib/scopes";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { ActionError } from "#/components/app/inline-alert";

type Policy = Schemas["TrustPolicy"];
type Provider = Schemas["CiProvider"];
type Condition = Schemas["Condition"];
type Scope = Schemas["Scope"];

const PROVIDERS: { value: Provider; label: string }[] = [
  { value: "github", label: "GitHub Actions" },
  { value: "gitlab", label: "GitLab CI" },
  { value: "buildkite", label: "Buildkite" },
  { value: "custom", label: "Another issuer" },
];

const providerLabel = (provider: Provider) => PROVIDERS.find((p) => p.value === provider)?.label ?? provider;

/** The conditions a new policy starts from: who owns the pipeline, then the default branch. */
function starting(provider: Provider): Condition[] {
  switch (provider) {
    case "github":
      return [
        { claim: "repository", match: "exact", value: "" },
        { claim: "ref", match: "exact", value: "refs/heads/main" },
      ];
    case "gitlab":
      return [
        { claim: "project_path", match: "exact", value: "" },
        { claim: "ref", match: "exact", value: "main" },
      ];
    case "buildkite":
      return [
        { claim: "organization_slug", match: "exact", value: "" },
        { claim: "pipeline_slug", match: "exact", value: "" },
      ];
    default:
      return [{ claim: "sub", match: "exact", value: "" }];
  }
}

type Draft = {
  name: string;
  provider: Provider;
  issuer: string;
  audience: string;
  conditions: Condition[];
  scopes: Scope[];
  environmentIds: string[];
  enabled: boolean;
};

function draftOf(policy: Policy): Draft {
  return {
    name: policy.name,
    provider: policy.provider,
    issuer: policy.issuer,
    audience: policy.audience,
    conditions: policy.conditions,
    scopes: policy.scopes,
    environmentIds: policy.environmentIds,
    enabled: policy.enabled,
  };
}

export function TrustPolicies({
  org,
  projectId,
  environments,
  admin,
}: {
  org: string;
  projectId: string;
  environments: Schemas["Environment"][];
  admin: boolean;
}) {
  const { data } = useSuspenseQuery(trustPoliciesQuery(org, projectId));
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  return (
    <Section
      id="trust-policies"
      title="CI trust policies"
      description="CI jobs whose OIDC id token matches a policy exchange it for a token valid an hour, with the policy's scopes in this project, so no API key sits in CI. An environment's secrets reach only the jobs whose policy names it."
      actions={
        admin &&
        !adding && (
          <Button size="sm" variant="outline" onClick={() => setAdding(true)}>
            <Plus /> Add trust policy
          </Button>
        )
      }
    >
      {adding && (
        <PolicyForm
          org={org}
          projectId={projectId}
          environments={environments}
          presets={data.presets}
          grantable={data.grantableScopes}
          initial={{
            name: "",
            provider: "github",
            issuer: "",
            audience: data.defaultAudience,
            conditions: starting("github"),
            scopes: ["suites:run"],
            environmentIds: [],
            enabled: true,
          }}
          onDone={() => setAdding(false)}
        />
      )}
      {data.policies.length === 0 && !adding ? (
        <div className="rounded-lg border bg-card">
          <EmptyState
            icon={ShieldCheck}
            title="No trust policies"
            description="CI authenticates with an API key until a policy trusts its provider's id tokens."
          />
        </div>
      ) : (
        <div className="flex flex-col gap-3">
          {data.policies.map((policy) =>
            editing === policy.id ? (
              <PolicyForm
                key={policy.id}
                org={org}
                projectId={projectId}
                environments={environments}
                presets={data.presets}
                grantable={data.grantableScopes}
                policy={policy}
                initial={draftOf(policy)}
                onDone={() => setEditing(null)}
              />
            ) : (
              <PolicyCard
                key={policy.id}
                org={org}
                projectId={projectId}
                policy={policy}
                environments={environments}
                admin={admin}
                onEdit={() => setEditing(policy.id)}
              />
            ),
          )}
        </div>
      )}
    </Section>
  );
}

function PolicyCard({
  org,
  projectId,
  policy,
  environments,
  admin,
  onEdit,
}: {
  org: string;
  projectId: string;
  policy: Policy;
  environments: Schemas["Environment"][];
  admin: boolean;
  onEdit: () => void;
}) {
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{id}/trust-policies/{policy}", {
          params: { path: { org, id: projectId, policy: policy.id } },
        }),
      ),
    { success: `Trust policy ${policy.name} deleted`, invalidates: [[...keys.org(org), "trust-policies"]] },
  );
  const names = policy.environmentIds
    .map((id) => environments.find((e) => e.id === id)?.name)
    .filter((name): name is string => Boolean(name));
  return (
    <article aria-label={`Trust policy ${policy.name}`} className="rounded-lg border bg-card">
      <div className="flex flex-wrap items-start justify-between gap-3 border-b px-4 py-3">
        <div className="flex min-w-0 flex-col gap-0.5">
          <div className="flex items-center gap-2">
            <h3 className="type-heading">{policy.name}</h3>
            <Badge variant="outline">{providerLabel(policy.provider)}</Badge>
            {!policy.enabled && <Badge variant="secondary">Off</Badge>}
          </div>
          <span className="truncate font-mono type-meta text-muted-foreground">{policy.issuer}</span>
        </div>
        {admin && (
          <div className="flex items-center gap-1">
            <Button variant="outline" size="sm" onClick={onEdit}>
              Edit
            </Button>
            <Confirm
              title={`Delete ${policy.name}?`}
              description="Every token exchanged under it stops working at once."
              action="Delete policy"
              onConfirm={() => remove.mutate(undefined)}
            >
              <Button variant="ghost" size="icon-sm" aria-label={`Delete ${policy.name}`}>
                <Trash2 />
              </Button>
            </Confirm>
          </div>
        )}
      </div>
      <dl className="grid gap-x-4 gap-y-2 px-4 py-3 sm:grid-cols-[140px_1fr]">
        <dt className="text-muted-foreground">Audience</dt>
        <dd className="font-mono type-meta break-all">{policy.audience}</dd>
        <dt className="text-muted-foreground">Conditions</dt>
        <dd className="flex flex-col gap-1">
          {policy.conditions.map((condition, i) => (
            <span key={i} className="font-mono type-meta">
              {condition.claim} {condition.match === "glob" ? "matches" : "="} {condition.value}
            </span>
          ))}
        </dd>
        <dt className="text-muted-foreground">Scopes</dt>
        <dd className="font-mono type-meta">{policy.scopes.join(", ")}</dd>
        <dt className="text-muted-foreground">Releases</dt>
        <dd>
          {names.length > 0
            ? `Secrets of ${names.join(", ")}, and the project's own`
            : "The project's and organization's values; no environment's"}
        </dd>
        <dt className="text-muted-foreground">Tokens</dt>
        <dd>
          {policy.liveTokens} live
          {policy.lastExchangedAt && (
            <>
              {", last exchanged "}
              <Timestamp iso={policy.lastExchangedAt} />
            </>
          )}
        </dd>
      </dl>
    </article>
  );
}

function PolicyForm({
  org,
  projectId,
  environments,
  presets,
  grantable,
  policy,
  initial,
  onDone,
}: {
  org: string;
  projectId: string;
  environments: Schemas["Environment"][];
  presets: Schemas["ProviderPreset"][];
  grantable: Scope[];
  policy?: Policy;
  initial: Draft;
  onDone: () => void;
}) {
  const [draft, setDraft] = useState<Draft>(initial);
  const preset = presets.find((p) => p.provider === draft.provider);
  const set = (change: Partial<Draft>) => setDraft((current) => ({ ...current, ...change }));
  const setCondition = (at: number, change: Partial<Condition>) =>
    set({ conditions: draft.conditions.map((c, i) => (i === at ? { ...c, ...change } : c)) });
  const own = environments.filter((e) => e.projectId === projectId);
  const body = {
    name: draft.name,
    provider: draft.provider,
    issuer: preset?.issuerFixed ? null : draft.issuer || null,
    audience: draft.audience,
    conditions: draft.conditions,
    scopes: draft.scopes,
    environmentIds: draft.environmentIds,
    enabled: draft.enabled,
  };
  const save = useAction(
    () =>
      policy
        ? unwrap(
            api.PUT("/api/v1/orgs/{org}/projects/{id}/trust-policies/{policy}", {
              params: { path: { org, id: projectId, policy: policy.id } },
              body,
            }),
          )
        : unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{id}/trust-policies", {
              params: { path: { org, id: projectId } },
              body,
            }),
          ),
    {
      success: `Trust policy ${draft.name.trim()} saved`,
      invalidates: [[...keys.org(org), "trust-policies"]],
      onSuccess: onDone,
      inline: true,
    },
  );
  const scopes = SCOPE_GROUPS.flatMap((group) => group.scopes).filter((scope) => grantable.includes(scope.value));
  const claims = `claims-${policy?.id ?? "new"}`;
  return (
    <form
      method="post"
      aria-label={policy ? `Edit ${policy.name}` : "New trust policy"}
      onSubmit={(event) => {
        event.preventDefault();
        save.mutate(undefined);
      }}
    >
      <FormSection
        title={policy ? `Edit ${policy.name}` : "New trust policy"}
        description="A token is admitted when it comes from the issuer, carries the audience, and meets every condition. One condition must pin whose pipeline it is, such as the repository."
        actions={
          <>
            <Button type="button" variant="ghost" size="sm" onClick={onDone}>
              Cancel
            </Button>
            <Button type="submit" size="sm" disabled={save.isPending || !draft.name.trim()}>
              {policy ? "Save policy" : "Add policy"}
            </Button>
          </>
        }
      >
        <ActionError action={save} title="Policy not saved" />
        <div className="grid gap-4 sm:grid-cols-2">
          <Field>
            <FieldLabel htmlFor="policy-name">Name</FieldLabel>
            <Input
              id="policy-name"
              value={draft.name}
              placeholder="main branch"
              onChange={(e) => set({ name: e.target.value })}
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="policy-provider">Provider</FieldLabel>
            <Select
              value={draft.provider}
              onValueChange={(value) => {
                const provider = value as Provider;
                set({
                  provider,
                  issuer: "",
                  conditions: policy ? draft.conditions : starting(provider),
                });
              }}
            >
              <SelectTrigger id="policy-provider" aria-label="Provider">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {PROVIDERS.map((provider) => (
                  <SelectItem key={provider.value} value={provider.value}>
                    {provider.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        </div>
        <Field>
          <FieldLabel htmlFor="policy-issuer">Issuer</FieldLabel>
          {preset?.issuerFixed ? (
            <Input id="policy-issuer" value={preset.issuer ?? ""} disabled className="font-mono" />
          ) : (
            <Input
              id="policy-issuer"
              className="font-mono"
              value={draft.issuer}
              placeholder={preset?.issuer ?? "https://issuer.example.com"}
              onChange={(e) => set({ issuer: e.target.value })}
            />
          )}
          <FieldDescription>
            {draft.provider === "gitlab"
              ? "gitlab.com unless you name your own instance."
              : "Its /.well-known/openid-configuration must name this issuer and its keys."}
          </FieldDescription>
        </Field>
        <Field>
          <FieldLabel htmlFor="policy-audience">Audience</FieldLabel>
          <Input
            id="policy-audience"
            className="font-mono"
            value={draft.audience}
            onChange={(e) => set({ audience: e.target.value })}
          />
          <FieldDescription>
            The <code>aud</code> CI asks its token for. <code>ferricheck</code> asks for the control plane's URL unless
            given <code>--oidc-audience</code>.
          </FieldDescription>
        </Field>
        <FieldSet>
          <FieldLegend variant="label">Conditions</FieldLegend>
          <datalist id={claims}>
            {(preset?.claims ?? []).map((claim) => (
              <option key={claim} value={claim} />
            ))}
          </datalist>
          <div className="flex flex-col gap-2">
            {draft.conditions.map((condition, at) => (
              <div key={at} className="flex flex-wrap items-center gap-2">
                <Input
                  aria-label={`Claim ${at + 1}`}
                  list={claims}
                  className="w-44 font-mono"
                  value={condition.claim}
                  onChange={(e) => setCondition(at, { claim: e.target.value })}
                />
                <Select
                  value={condition.match ?? "exact"}
                  onValueChange={(value) => setCondition(at, { match: value as Condition["match"] })}
                >
                  <SelectTrigger size="sm" aria-label={`Match ${at + 1}`} className="w-28">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="exact">is</SelectItem>
                    <SelectItem value="glob">matches</SelectItem>
                  </SelectContent>
                </Select>
                <Input
                  aria-label={`Value ${at + 1}`}
                  className="min-w-48 flex-1 font-mono"
                  value={condition.value}
                  onChange={(e) => setCondition(at, { value: e.target.value })}
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Remove condition ${at + 1}`}
                  onClick={() => set({ conditions: draft.conditions.filter((_, i) => i !== at) })}
                >
                  <X />
                </Button>
              </div>
            ))}
          </div>
          <div>
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => set({ conditions: [...draft.conditions, { claim: "", match: "exact", value: "" }] })}
            >
              <Plus /> Add condition
            </Button>
          </div>
          <FieldDescription>
            “matches” takes <code>*</code> for any run of characters, <code>/</code> included, such as{" "}
            <code>refs/heads/release/*</code>.
          </FieldDescription>
        </FieldSet>
        <FieldSet>
          <FieldLegend variant="label">Scopes</FieldLegend>
          <div className="flex flex-col gap-2">
            {scopes.map((scope) => {
              const id = `policy-scope-${policy?.id ?? "new"}-${scope.value}`;
              return (
                <div key={scope.value} className="flex items-start gap-3">
                  <Checkbox
                    id={id}
                    className="mt-0.5"
                    checked={draft.scopes.includes(scope.value)}
                    onCheckedChange={(checked) =>
                      set({
                        scopes: checked
                          ? [...draft.scopes, scope.value]
                          : draft.scopes.filter((s) => s !== scope.value),
                      })
                    }
                  />
                  <label htmlFor={id} className="flex cursor-pointer flex-col gap-0.5">
                    <span className="font-mono type-meta">{scope.value}</span>
                    <span className="text-muted-foreground">{scope.description}</span>
                  </label>
                </div>
              );
            })}
          </div>
        </FieldSet>
        {own.length > 0 && (
          <FieldSet>
            <FieldLegend variant="label">Environments it releases</FieldLegend>
            <div className="flex flex-wrap gap-4">
              {own.map((environment) => {
                const id = `policy-environment-${policy?.id ?? "new"}-${environment.id}`;
                return (
                  <div key={environment.id} className="flex items-center gap-2">
                    <Checkbox
                      id={id}
                      checked={draft.environmentIds.includes(environment.id)}
                      onCheckedChange={(checked) =>
                        set({
                          environmentIds: checked
                            ? [...draft.environmentIds, environment.id]
                            : draft.environmentIds.filter((e) => e !== environment.id),
                        })
                      }
                    />
                    <label htmlFor={id} className="cursor-pointer font-mono type-meta">
                      {environment.name}
                    </label>
                  </div>
                );
              })}
            </div>
            <FieldDescription>
              Runs in any other environment are refused, and its secrets never reach these jobs.
            </FieldDescription>
          </FieldSet>
        )}
        <div className="flex items-center gap-3">
          <Switch
            id={`policy-enabled-${policy?.id ?? "new"}`}
            checked={draft.enabled}
            onCheckedChange={(enabled) => set({ enabled })}
          />
          <label htmlFor={`policy-enabled-${policy?.id ?? "new"}`}>On</label>
        </div>
      </FormSection>
    </form>
  );
}
