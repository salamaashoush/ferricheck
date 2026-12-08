import { Link, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { Plus, ShieldCheck, Trash2, X } from "lucide-react";
import { ApiError, api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, trustPoliciesQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import { SettingsCard } from "#/components/app/settings";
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
import { Spinner } from "#/components/ui/spinner";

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
export function starting(provider: Provider): Condition[] {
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

export function draftOf(policy: Policy): Draft {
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
  project,
  environments,
  admin,
}: {
  org: string;
  project: string;
  environments: Schemas["Environment"][];
  admin: boolean;
}) {
  const { data } = useSuspenseQuery(trustPoliciesQuery(org, project));
  const add = admin && (
    <Button size="sm" asChild>
      <Link to="/$org/$project/settings/ci/new" params={{ org, project }}>
        <Plus /> Add trust policy
      </Link>
    </Button>
  );
  return (
    <SettingsCard
      id="trust-policies"
      title="CI trust policies"
      description="CI jobs whose OIDC id token matches a policy exchange it for a token valid an hour, with the policy's scopes in this project, so no API key sits in CI. An environment's secrets reach only the jobs whose policy names it."
      headerActions={data.policies.length > 0 && add}
      list={
        data.policies.length === 0 ? (
          <EmptyState
            icon={ShieldCheck}
            title="No trust policies yet"
            description="A policy lets CI jobs sign in with their provider's id token, so no API key sits in CI; until one exists, CI authenticates with an API key."
            action={add}
          />
        ) : (
          <div className="flex flex-col divide-y">
            {data.policies.map((policy) => (
              <PolicyCard
                key={policy.id}
                org={org}
                project={project}
                policy={policy}
                environments={environments}
                admin={admin}
              />
            ))}
          </div>
        )
      }
    />
  );
}

function PolicyCard({
  org,
  project,
  policy,
  environments,
  admin,
}: {
  org: string;
  project: string;
  policy: Policy;
  environments: Schemas["Environment"][];
  admin: boolean;
}) {
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/trust-policies/{policy}", {
          params: { path: { org, project, policy: policy.id } },
        }),
      ),
    {
      success: `Trust policy ${policy.name} deleted`,
      invalidates: [[...keys.org(org), "trust-policies"]],
      inline: true,
    },
  );
  const names = policy.environmentIds
    .map((id) => environments.find((e) => e.id === id)?.name)
    .filter((name): name is string => Boolean(name));
  return (
    <article aria-label={`Trust policy ${policy.name}`}>
      <div className="flex flex-wrap items-start justify-between gap-3 px-6 pt-4">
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
            <Button variant="outline" size="sm" asChild>
              <Link to="/$org/$project/settings/ci/$policyId" params={{ org, project, policyId: policy.id }}>
                Edit
              </Link>
            </Button>
            <ConfirmDialog
              title={`Delete ${policy.name}?`}
              description="Every token exchanged under it stops working at once."
              action="Delete policy"
              onConfirm={() => remove.mutateAsync(undefined)}
            >
              <Button variant="ghost" size="icon-sm" aria-label={`Delete ${policy.name}`}>
                <Trash2 />
              </Button>
            </ConfirmDialog>
          </div>
        )}
      </div>
      <dl className="grid gap-x-4 gap-y-2 px-6 pt-3 pb-4 sm:grid-cols-[140px_1fr]">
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

/**
 * A trust policy's whole definition, on a page of its own: who issues the
 * token, the conditions it must meet, the scopes it grants and the
 * environments whose secrets it releases.
 */
export function PolicyForm({
  org,
  project,
  environments,
  presets,
  grantable,
  policy,
  initial,
}: {
  org: string;
  project: string;
  environments: Schemas["Environment"][];
  presets: Schemas["ProviderPreset"][];
  grantable: Scope[];
  policy?: Policy;
  initial: Draft;
}) {
  const navigate = useNavigate();
  const [draft, setDraft] = useState<Draft>(initial);
  const [submitCount, setSubmitCount] = useState(0);
  const saved = useRef(false);
  const dirty = JSON.stringify(draft) !== JSON.stringify(initial);
  const back = () => navigate({ to: "/$org/$project/settings/ci", params: { org, project } });
  const preset = presets.find((p) => p.provider === draft.provider);
  const set = (change: Partial<Draft>) => setDraft((current) => ({ ...current, ...change }));
  const setCondition = (at: number, change: Partial<Condition>) =>
    set({ conditions: draft.conditions.map((c, i) => (i === at ? { ...c, ...change } : c)) });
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
            api.PUT("/api/v1/orgs/{org}/projects/{project}/trust-policies/{policy}", {
              params: { path: { org, project, policy: policy.id } },
              body,
            }),
          )
        : unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/trust-policies", {
              params: { path: { org, project } },
              body,
            }),
          ),
    {
      success: `Trust policy ${draft.name.trim()} saved`,
      invalidates: [[...keys.org(org), "trust-policies"]],
      onSuccess: () => {
        saved.current = true;
        void back();
      },
      inline: true,
    },
  );
  const scopes = SCOPE_GROUPS.flatMap((group) => group.scopes).filter((scope) => grantable.includes(scope.value));
  const claims = `claims-${policy?.id ?? "new"}`;
  const errorField = save.error instanceof ApiError ? save.error.field : undefined;
  const fieldMatches = (prefixes: readonly string[]) =>
    Boolean(
      errorField &&
      prefixes.some((f) => errorField === f || errorField.startsWith(`${f}.`) || errorField.startsWith(`${f}[`)),
    );
  const filledConditions = draft.conditions.filter((c) => c.claim.trim() && c.value.trim()).length;
  return (
    <form
      method="post"
      aria-label={policy ? `Edit ${policy.name}` : "New trust policy"}
      onSubmit={(event) => {
        event.preventDefault();
        setSubmitCount((n) => n + 1);
        save.mutate(undefined);
      }}
    >
      <ActionError action={save} title="Policy not saved" className="mb-6" />
      <FormSection
        title="Identity"
        description="A token is admitted when it comes from the issuer, carries the audience, and meets every condition."
        collapsible
        defaultOpen={true}
        summary={[draft.name.trim() || "Unnamed", providerLabel(draft.provider), draft.enabled ? "On" : "Off"]}
        invalid={fieldMatches(["name", "provider", "issuer", "audience", "enabled"])}
        expandSignal={submitCount}
      >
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
        <div className="flex items-center gap-3">
          <Switch
            id={`policy-enabled-${policy?.id ?? "new"}`}
            checked={draft.enabled}
            onCheckedChange={(enabled) => set({ enabled })}
          />
          <label htmlFor={`policy-enabled-${policy?.id ?? "new"}`}>On</label>
        </div>
      </FormSection>
      <FormSection
        title="Conditions"
        description="Claims the token must carry. One condition must pin whose pipeline it is, such as the repository."
        collapsible
        defaultOpen={true}
        summary={[
          draft.conditions.length === 0
            ? "No conditions"
            : draft.conditions.length === 1
              ? "1 condition"
              : `${draft.conditions.length} conditions`,
          filledConditions < draft.conditions.length
            ? `${draft.conditions.length - filledConditions} incomplete`
            : false,
        ]}
        invalid={fieldMatches(["conditions"])}
        expandSignal={submitCount}
      >
        <FieldSet>
          <FieldLegend variant="label" className="sr-only">
            Conditions
          </FieldLegend>
          <datalist id={claims}>
            {(preset?.claims ?? []).map((claim) => (
              <option key={claim} value={claim} aria-label={claim} />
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
      </FormSection>
      <FormSection
        title="Access"
        description="What an exchanged token may do in this project, and which secrets reach it."
        collapsible
        defaultOpen={true}
        summary={[
          draft.scopes.length === 0
            ? "No scopes"
            : draft.scopes.length === 1
              ? "1 scope"
              : `${draft.scopes.length} scopes`,
          environments.length > 0
            ? draft.environmentIds.length === 0
              ? "No environments"
              : draft.environmentIds.length === 1
                ? "1 environment"
                : `${draft.environmentIds.length} environments`
            : false,
        ]}
        invalid={fieldMatches(["scopes", "environmentIds", "environment_ids"])}
        expandSignal={submitCount}
      >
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
        {environments.length > 0 && (
          <FieldSet>
            <FieldLegend variant="label">Environments it releases</FieldLegend>
            <div className="flex flex-wrap gap-4">
              {environments.map((environment) => {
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
      </FormSection>
      <ActionBar dirty={dirty}>
        <Button type="button" variant="outline" onClick={() => void back()}>
          Cancel
        </Button>
        <Button type="submit" disabled={save.isPending || !draft.name.trim()} aria-busy={save.isPending || undefined}>
          {save.isPending && <Spinner />}
          {policy ? "Save policy" : "Add policy"}
        </Button>
      </ActionBar>
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description={
          policy ? "The changes to this policy are lost if you leave now." : "The policy you started is not added."
        }
      />
    </form>
  );
}
