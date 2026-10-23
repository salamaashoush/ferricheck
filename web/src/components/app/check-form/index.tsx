import { Link } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { GitCompare } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { ApiError } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  environmentsQuery,
  locationsQuery,
  projectsQuery,
  secretsQuery,
  tunnelsQuery,
  usageQuery,
  variablesQuery,
} from "#/api/queries";
import { CodeDiff } from "#/components/app/code/code-diff";
import { typescriptIntelligence } from "#/components/app/code/ts/typescript";
import { BrowserFields, CaptureFields } from "#/components/app/check-form/browser-fields";
import { VisualFields } from "#/components/app/check-form/visual-fields";
import { HttpFields } from "#/components/app/check-form/http-fields";
import { MultistepFields } from "#/components/app/check-form/multistep-fields";
import { DnsFields, SslFields, TcpFields } from "#/components/app/check-form/network-fields";
import { PerformanceFields } from "#/components/app/check-form/performance-fields";
import { AccessibilityFields } from "#/components/app/check-form/accessibility-fields";
import { Errors, HeaderRows, INTERVALS } from "#/components/app/check-form/shared";
import { TestPanel } from "#/components/app/check-form/test-panel";
import { canTunnel, formField, inputFrom } from "#/components/app/check-form/values";
import type { CheckValues } from "#/components/app/check-form/values";
import {
  ActionBar,
  FormSection,
  LeaveGuard,
  clearServerErrors,
  placeError,
  retireServerError,
  showServerError,
  useAppForm,
} from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { KindIcon, SEVERITIES, kindLabel } from "#/components/app/status";
import { SegmentedControl } from "#/components/app/toolbar";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";

export { defaults, fromCheck } from "#/components/app/check-form/values";
export type { CheckValues } from "#/components/app/check-form/values";

const SCRIPT_INTELLIGENCE = typescriptIntelligence();

const TARGET: Record<CheckKind, { title: string; description: string }> = {
  http: { title: "Request", description: "The request to send, and what the response must satisfy." },
  tcp: { title: "Connection", description: "The host and port to connect to, what to send, and what must come back." },
  browser: { title: "Journey", description: "A browser test that passes when the journey works." },
  performance: { title: "Page", description: "The page to load, and the Web Vitals budgets it must meet." },
  heartbeat: { title: "Heartbeat", description: "How often your job pings, and how late it may be." },
  dns: { title: "Query", description: "The name to resolve, and what the answer must contain." },
  ssl: { title: "Certificate", description: "The server to connect to, and what its certificate must satisfy." },
  multistep: { title: "Requests", description: "API calls in order, each able to use values earlier ones returned." },
  accessibility: {
    title: "Page",
    description: "The page to audit with axe-core, the standards it must meet, and how many violations it may have.",
  },
};

const KINDS = [
  "http",
  "multistep",
  "browser",
  "performance",
  "accessibility",
  "tcp",
  "dns",
  "ssl",
  "heartbeat",
] as const;

const NO_ENVIRONMENT = "none";
const NO_TUNNEL = "none";

function variableName(text: string) {
  return text.toUpperCase().replace(/[^A-Z0-9_]/g, "_");
}

/**
 * The names a check in `projectId` and `environmentId` reads, as the
 * control plane resolves them: the organization's, its project's, and its
 * environment's.
 */
function readableNames(
  values: readonly { name: string; projectId?: string | null; environmentId?: string | null }[],
  projectId: string,
  environmentId: string,
): string[] {
  const names = values
    .filter(
      (value) =>
        !value.projectId ||
        (value.projectId === projectId && (!value.environmentId || value.environmentId === environmentId)),
    )
    .map((value) => value.name);
  return [...new Set(names)].sort();
}

export function CheckForm({
  org,
  initial,
  submitLabel,
  onSubmit,
  lockKind = false,
  onCancel,
  version,
  deployKey,
  proposal,
  recordAction,
}: {
  org: string;
  initial: CheckValues;
  submitLabel: string;
  onSubmit: (input: Schemas["CheckInput"]) => Promise<void>;
  lockKind?: boolean;
  onCancel?: () => void;
  /** Updates: the version being edited, so a newer save elsewhere is not overwritten. */
  version?: number;
  /** Set when `deploy` manages this check. */
  deployKey?: string | null;
  /** A script someone (the AI diagnosis) proposes in place of the saved one, reviewed before it applies. */
  proposal?: string;
  /** Offered beside a browser check's script: record one instead of writing it. */
  recordAction?: ReactNode;
}) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const secrets = useQuery(secretsQuery(org)).data;
  const variables = useQuery(variablesQuery(org)).data;
  const environments = useQuery(environmentsQuery(org)).data;
  const limits = useQuery(usageQuery(org)).data?.limits;
  const minInterval = (kind: CheckKind) =>
    kind === "browser" || kind === "performance" || kind === "accessibility"
      ? (limits?.minBrowserIntervalSeconds ?? 0)
      : (limits?.minIntervalSeconds ?? 0);
  const [error, setError] = useState<string>();
  const [conflict, setConflict] = useState<string>();
  const [reviewing, setReviewing] = useState(false);
  const [applied, setApplied] = useState(false);
  const saved = useRef(false);
  const runTest = useRef<(() => void) | null>(null);
  // Callers rebuild `initial` on every render, and the form resets whenever
  // its defaults change, so a live update or any parent render would wipe
  // what the user has typed. The form starts from the values it mounted with.
  const [start] = useState(initial);
  const form = useAppForm({
    defaultValues: start,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      setConflict(undefined);
      const local: [string, string][] = [];
      if (!value.name.trim()) local.push(["name", "Give the check a name."]);
      if (value.kind !== "heartbeat" && value.locations.length === 0)
        local.push(["locations", "Pick at least one location."]);
      if (local.length > 0) {
        for (const [name, message] of local) showServerError(form, name, message);
        return;
      }
      try {
        saved.current = true;
        await onSubmit(inputFrom(value, version));
      } catch (cause) {
        saved.current = false;
        if (cause instanceof ApiError && cause.status === 409 && version !== undefined) {
          setConflict(cause.message);
          return;
        }
        setError(placeError(form, cause, (field) => formField(value.kind, field)));
      }
    },
  });

  // The plan's floors can arrive after a kind was picked; the schedule moves
  // up to them then rather than offering an interval the plan refuses.
  const kind = useStore(form.store, (state) => state.values.kind);
  const floor = limits ? minInterval(kind) : 0;
  useEffect(() => {
    if (floor > 0 && form.getFieldValue("intervalSeconds") < floor) form.setFieldValue("intervalSeconds", floor);
  }, [floor, form]);

  const projectId = useStore(form.store, (state) => state.values.projectId);
  const environmentId = useStore(form.store, (state) => state.values.environmentId);
  const ownNames = useStore(form.store, (state) =>
    state.values.variables
      .map((row) => row.name.trim())
      .filter(Boolean)
      .join("\n"),
  );
  const dirty = useStore(form.store, (state) => state.isDirty);
  const projectTunnels = useQuery({ ...tunnelsQuery(org, projectId), enabled: Boolean(projectId) }).data?.filter(
    (tunnel) => !tunnel.ephemeral,
  );
  const projectEnvironments = useMemo(
    () => (environments ?? []).filter((e) => e.projectId === projectId),
    [environments, projectId],
  );
  const secretNames = useMemo(
    () => readableNames(secrets ?? [], projectId, environmentId),
    [secrets, projectId, environmentId],
  );
  const names = useMemo(
    () =>
      [
        ...new Set([
          ...secretNames,
          ...readableNames(variables ?? [], projectId, environmentId),
          ...(ownNames ? ownNames.split("\n") : []),
        ]),
      ].sort(),
    [secretNames, variables, projectId, environmentId, ownNames],
  );

  return (
    <form
      method="post"
      noValidate
      className="grid grid-cols-1 gap-x-8 gap-y-8 xl:grid-cols-[minmax(0,1fr)_minmax(380px,460px)]"
      onSubmit={(event) => {
        event.preventDefault();
        clearServerErrors(form);
        void form.handleSubmit();
      }}
    >
      <div className="min-w-0">
        {deployKey && (
          <InlineAlert tone="warn" title="Managed by deploy" className="mb-6">
            This check is defined in code as <code className="font-mono">{deployKey}</code>. The next deploy replaces
            anything changed here, so change it in code instead.
          </InlineAlert>
        )}
        {proposal && !applied && (
          <InlineAlert tone="info" title="The AI proposed a repair" className="mb-6">
            <p>Nothing changes until you apply it. Review what it would change in the script first.</p>
            <Button type="button" variant="outline" size="sm" className="mt-2" onClick={() => setReviewing(true)}>
              <GitCompare /> Review the change
            </Button>
          </InlineAlert>
        )}
        {proposal && applied && (
          <InlineAlert tone="info" title="Repair applied to the script" className="mb-6">
            Run a test to see it work, then save. Leaving without saving keeps the old script.
          </InlineAlert>
        )}
        {conflict && (
          <InlineAlert tone="warn" title="Someone else saved this check" className="mb-6">
            {conflict}
          </InlineAlert>
        )}

        <FormSection title="Check" description="What kind of check, what to call it, and how to find it later.">
          <FieldGroup>
            <form.Field
              name="kind"
              listeners={{
                // A kind with a longer minimum interval moves the schedule up to it.
                onChange: ({ value }) => {
                  clearServerErrors(form);
                  const floor = minInterval(value);
                  if (form.getFieldValue("intervalSeconds") < floor) form.setFieldValue("intervalSeconds", floor);
                  if (
                    (value === "browser" || value === "performance" || value === "accessibility") &&
                    form.getFieldValue("timeoutMs") < 30_000
                  )
                    form.setFieldValue("timeoutMs", 60_000);
                },
              }}
            >
              {(field) =>
                lockKind ? (
                  <Field>
                    <FieldLabel>Kind</FieldLabel>
                    <p className="flex items-center gap-2">
                      <KindIcon kind={field.state.value} />
                      {kindLabel(field.state.value)}
                      <span className="text-faint">· a check cannot change kind</span>
                    </p>
                  </Field>
                ) : (
                  <FieldSet>
                    <FieldLegend variant="label">Kind</FieldLegend>
                    <RadioGroup
                      className="grid grid-cols-[repeat(auto-fill,minmax(8.5rem,1fr))] gap-2"
                      value={field.state.value}
                      onValueChange={(value) => field.handleChange(value as CheckKind)}
                    >
                      {KINDS.map((kind) => (
                        <FieldLabel key={kind} htmlFor={`kind-${kind}`} className="cursor-pointer">
                          <Field orientation="horizontal" className="gap-2 px-3 py-2.5">
                            <RadioGroupItem value={kind} id={`kind-${kind}`} className="sr-only" />
                            <KindIcon kind={kind} />
                            <span>{kindLabel(kind)}</span>
                          </Field>
                        </FieldLabel>
                      ))}
                    </RadioGroup>
                  </FieldSet>
                )
              }
            </form.Field>
            <div className="grid gap-4 md:grid-cols-2">
              <form.AppField name="name">
                {(field) => <field.TextField label="Name" placeholder="Checkout API" />}
              </form.AppField>
              <form.Field
                name="projectId"
                listeners={{
                  onChange: () => {
                    form.setFieldValue("environmentId", "");
                    form.setFieldValue("tunnelId", "");
                  },
                }}
              >
                {(field) => (
                  <Field>
                    <FieldLabel>Project</FieldLabel>
                    <Select value={field.state.value} onValueChange={field.handleChange}>
                      <SelectTrigger aria-label="Project">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {projects.map((project) => (
                          <SelectItem key={project.id} value={project.id}>
                            {project.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </Field>
                )}
              </form.Field>
            </div>
            <div className="grid gap-4 md:grid-cols-2">
              <form.Field name="environmentId">
                {(field) => (
                  <Field>
                    <FieldLabel>Environment</FieldLabel>
                    <Select
                      value={field.state.value || NO_ENVIRONMENT}
                      onValueChange={(value) => field.handleChange(value === NO_ENVIRONMENT ? "" : value)}
                    >
                      <SelectTrigger aria-label="Environment" aria-invalid={field.state.meta.errors.length > 0}>
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value={NO_ENVIRONMENT}>None</SelectItem>
                        {projectEnvironments.map((environment) => (
                          <SelectItem key={environment.id} value={environment.id}>
                            {environment.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    {field.state.meta.errors.length > 0 ? (
                      <Errors meta={field.state.meta} />
                    ) : (
                      <FieldDescription>
                        {projectEnvironments.length > 0
                          ? "Its variables and secrets override the project's."
                          : "The project has no environments yet; add them on its settings page."}
                      </FieldDescription>
                    )}
                  </Field>
                )}
              </form.Field>
              <form.AppField name="tags">
                {(field) => (
                  <field.TextField
                    label="Tags"
                    placeholder="prod, checkout"
                    description="Comma separated. Maintenance windows, alert routes and CI runs can select checks by tag."
                  />
                )}
              </form.AppField>
            </div>
          </FieldGroup>
        </FormSection>

        <form.Subscribe selector={(state) => state.values.kind}>
          {(kind) => (
            <>
              <FormSection title={TARGET[kind].title} description={TARGET[kind].description}>
                {kind === "http" && <HttpFields form={form} variables={names} secretNames={secretNames} />}
                {kind === "tcp" && <TcpFields form={form} />}
                {kind === "browser" && (
                  <BrowserFields
                    form={form}
                    org={org}
                    variables={names}
                    secretNames={secretNames}
                    scriptExtensions={SCRIPT_INTELLIGENCE}
                    onRun={() => runTest.current?.()}
                    record={recordAction}
                  />
                )}
                {kind === "performance" && <PerformanceFields form={form} />}
                {kind === "accessibility" && <AccessibilityFields form={form} />}
                {kind === "dns" && <DnsFields form={form} />}
                {kind === "ssl" && <SslFields form={form} secretNames={secretNames} />}
                {kind === "multistep" && <MultistepFields form={form} variables={names} secretNames={secretNames} />}
                {kind === "heartbeat" && (
                  <div className="grid gap-4 md:grid-cols-2">
                    <form.AppField name="heartbeat.periodSeconds">
                      {(field) => (
                        <field.NumberField
                          label="Expected every (seconds)"
                          min={30}
                          description="How often your job pings."
                        />
                      )}
                    </form.AppField>
                    <form.AppField name="heartbeat.graceSeconds">
                      {(field) => (
                        <field.NumberField
                          label="Grace (seconds)"
                          min={0}
                          description="Lateness to tolerate before failing."
                        />
                      )}
                    </form.AppField>
                  </div>
                )}
              </FormSection>
              {kind !== "heartbeat" && (
                <FormSection
                  title="Variables"
                  description="Values for this check alone, over its environment's, project's and organization's. Shown in clear, so keep credentials in secrets."
                >
                  <form.Field name="variables">
                    {(field) => (
                      <div className="flex flex-col gap-2">
                        <HeaderRows
                          label="Variable"
                          headers={field.state.value}
                          onChange={field.handleChange}
                          namePlaceholder="BASE_URL"
                          valuePlaceholder="https://staging.example.com"
                          nameOf={variableName}
                        />
                        <Errors meta={field.state.meta} />
                      </div>
                    )}
                  </form.Field>
                </FormSection>
              )}
              {(kind === "browser" || kind === "performance" || kind === "accessibility") && (
                <FormSection
                  title="Evidence"
                  description={
                    kind === "browser"
                      ? "What a run keeps beyond its result, to see what the page did."
                      : "What a run keeps beyond its result. Failures always keep a screenshot."
                  }
                >
                  <CaptureFields form={form} kind={kind} />
                </FormSection>
              )}
              {kind === "browser" && (
                <FormSection
                  title="Visual comparisons"
                  description="How the script's toHaveScreenshot calls are judged. Baselines are kept here: the first screenshot becomes the baseline, and later changes wait in the check's visual review."
                >
                  <VisualFields form={form} />
                </FormSection>
              )}
            </>
          )}
        </form.Subscribe>

        <form.Subscribe selector={(state) => state.values.kind}>
          {(kind) =>
            kind !== "heartbeat" && (
              <FormSection title="Schedule" description="Where it runs, how often, and how long a run may take.">
                <FieldGroup>
                  <form.Field name="locations">
                    {(field) => (
                      <FieldSet>
                        <FieldLegend variant="label">Locations</FieldLegend>
                        <div className="grid gap-2 sm:grid-cols-2">
                          {locations.map((location) => (
                            <FieldLabel key={location.id} htmlFor={`loc-${location.id}`} className="cursor-pointer">
                              <Field orientation="horizontal">
                                <Checkbox
                                  id={`loc-${location.id}`}
                                  checked={field.state.value.includes(location.id)}
                                  onCheckedChange={(checked) =>
                                    field.handleChange(
                                      checked
                                        ? [...field.state.value, location.id]
                                        : field.state.value.filter((id) => id !== location.id),
                                    )
                                  }
                                />
                                <span className="flex-1">{location.name}</span>
                                <span className="type-meta text-muted-foreground">
                                  {location.private ? "private" : location.region}
                                  {location.runnersOnline === 0 && " · offline"}
                                </span>
                              </Field>
                            </FieldLabel>
                          ))}
                        </div>
                        <Errors meta={field.state.meta} />
                      </FieldSet>
                    )}
                  </form.Field>
                  <form.Subscribe selector={(state) => state.values.locations.length}>
                    {(count) =>
                      count > 1 && (
                        <form.Field name="runStrategy">
                          {(field) => (
                            <Field>
                              <FieldLabel>Each interval</FieldLabel>
                              <SegmentedControl
                                label="Each interval"
                                value={field.state.value}
                                onChange={field.handleChange}
                                items={[
                                  { value: "parallel", label: "Run from every location" },
                                  { value: "round_robin", label: "Run from one location, in turn" },
                                ]}
                              />
                              <FieldDescription>
                                {field.state.value === "round_robin"
                                  ? `Each location runs every ${count} intervals, so the check costs one run per interval.`
                                  : `${count} runs per interval, one from each location.`}
                              </FieldDescription>
                            </Field>
                          )}
                        </form.Field>
                      )
                    }
                  </form.Subscribe>
                  <div className="grid gap-4 md:grid-cols-2">
                    <form.Field name="tunnelId">
                      {(field) => (
                        <Field>
                          <FieldLabel>Tunnel</FieldLabel>
                          <Select
                            value={(canTunnel(kind) && field.state.value) || NO_TUNNEL}
                            onValueChange={(value) => field.handleChange(value === NO_TUNNEL ? "" : value)}
                            disabled={!canTunnel(kind)}
                          >
                            <SelectTrigger aria-label="Tunnel" aria-invalid={field.state.meta.errors.length > 0}>
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value={NO_TUNNEL}>None, straight from the locations</SelectItem>
                              {(projectTunnels ?? []).map((tunnel) => (
                                <SelectItem key={tunnel.id} value={tunnel.id}>
                                  {tunnel.name}
                                  {!tunnel.connected && " (no agent connected)"}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                          {field.state.meta.errors.length > 0 ? (
                            <Errors meta={field.state.meta} />
                          ) : (
                            <FieldDescription>
                              {!canTunnel(kind) ? (
                                `A ${kindLabel(kind)} check makes no connection a tunnel could carry.`
                              ) : projectTunnels && projectTunnels.length === 0 ? (
                                <>
                                  The project has no tunnels yet; add one under{" "}
                                  <Link
                                    to="/$org/settings/tunnels"
                                    params={{ org }}
                                    search={{ project: projectId }}
                                    className="text-link hover:underline"
                                  >
                                    Tunnels
                                  </Link>{" "}
                                  to reach hosts only your network can.
                                </>
                              ) : (
                                "Its connections leave through an agent inside your network, to reach hosts only that network can."
                              )}
                            </FieldDescription>
                          )}
                        </Field>
                      )}
                    </form.Field>
                  </div>
                  <div className="grid gap-4 md:grid-cols-3">
                    <form.Field name="intervalSeconds">
                      {(field) => (
                        <Field>
                          <FieldLabel>Run every</FieldLabel>
                          <Select
                            value={String(field.state.value)}
                            onValueChange={(v) => field.handleChange(Number(v))}
                          >
                            <SelectTrigger aria-label="Run every" aria-invalid={field.state.meta.errors.length > 0}>
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              {INTERVALS.filter(([seconds]) => seconds >= minInterval(kind)).map(([seconds, label]) => (
                                <SelectItem key={seconds} value={String(seconds)}>
                                  {label}
                                </SelectItem>
                              ))}
                            </SelectContent>
                          </Select>
                          <Errors meta={field.state.meta} />
                        </Field>
                      )}
                    </form.Field>
                    <form.AppField name="timeoutMs">
                      {(field) => <field.NumberField label="Timeout (ms)" min={1000} max={300000} step={1000} />}
                    </form.AppField>
                    <form.AppField name="degradedMs">
                      {(field) => (
                        <field.NumberField
                          label="Degraded above (ms)"
                          min={1}
                          placeholder="Off"
                          description="Slower runs pass but show as degraded."
                        />
                      )}
                    </form.AppField>
                  </div>
                </FieldGroup>
              </FormSection>
            )
          }
        </form.Subscribe>

        <FormSection title="Alerting" description="When failures open an incident, and when it resolves.">
          <FieldGroup>
            <div className="grid gap-4 md:grid-cols-3">
              <form.AppField name="retries">
                {(field) => (
                  <field.NumberField label="Retries" min={0} max={3} description="Before a failure counts." />
                )}
              </form.AppField>
              <form.Subscribe selector={(state) => state.values.retries}>
                {(retries) => (
                  <>
                    <form.AppField name="retryDelaySeconds">
                      {(field) => (
                        <field.NumberField
                          label="Wait before retrying (s)"
                          min={0}
                          max={600}
                          disabled={retries === 0}
                          description="Time for a blip to clear."
                        />
                      )}
                    </form.AppField>
                    <form.Field name="retryBackoff">
                      {(field) => (
                        <Field>
                          <FieldLabel>Each retry waits</FieldLabel>
                          <Select
                            value={field.state.value}
                            onValueChange={(v) => field.handleChange(v as CheckValues["retryBackoff"])}
                            disabled={retries < 2}
                          >
                            <SelectTrigger aria-label="Each retry waits">
                              <SelectValue />
                            </SelectTrigger>
                            <SelectContent>
                              <SelectItem value="fixed">The same</SelectItem>
                              <SelectItem value="linear">Longer each time</SelectItem>
                              <SelectItem value="exponential">Twice as long</SelectItem>
                            </SelectContent>
                          </Select>
                        </Field>
                      )}
                    </form.Field>
                  </>
                )}
              </form.Subscribe>
            </div>
            <form.Subscribe
              selector={(state) => [state.values.kind, state.values.retries, state.values.locations.length] as const}
            >
              {([kind, retries, count]) =>
                kind !== "heartbeat" &&
                retries > 0 &&
                count > 1 && (
                  <form.AppField name="retryElsewhere">
                    {(field) => (
                      <field.SwitchField
                        label="Retry from another location"
                        description="A failed attempt is retried from another of the check's locations with a runner online, so trouble on one location's own network does not count. The result still counts for the location that failed."
                      />
                    )}
                  </form.AppField>
                )
              }
            </form.Subscribe>
            <div className="grid gap-4 md:grid-cols-3">
              <form.AppField name="failureThreshold">
                {(field) => (
                  <field.NumberField label="Open incident after" min={1} max={10} description="Failures in a row." />
                )}
              </form.AppField>
              <form.Subscribe selector={(state) => [state.values.kind, state.values.locations.length] as const}>
                {([kind, count]) =>
                  kind !== "heartbeat" &&
                  count > 1 && (
                    <form.AppField name="locationQuorum">
                      {(field) => (
                        <field.NumberField
                          label="Failing at"
                          min={1}
                          max={count}
                          description={`Of ${count} locations, before an incident opens.`}
                        />
                      )}
                    </form.AppField>
                  )
                }
              </form.Subscribe>
              <form.AppField name="recoveryThreshold">
                {(field) => <field.NumberField label="Resolve after" min={1} max={10} description="Passes in a row." />}
              </form.AppField>
            </div>
            <div className="grid gap-4 md:grid-cols-3">
              <form.Field name="severity">
                {(field) => (
                  <Field>
                    <FieldLabel>Incident severity</FieldLabel>
                    <Select
                      value={field.state.value}
                      onValueChange={(v) => field.handleChange(v as CheckValues["severity"])}
                    >
                      <SelectTrigger aria-label="Incident severity">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {SEVERITIES.map((s) => (
                          <SelectItem key={s.value} value={s.value}>
                            {s.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                    <FieldDescription>Where its incidents start.</FieldDescription>
                  </Field>
                )}
              </form.Field>
            </div>
            <form.AppField name="enabled">
              {(field) => (
                <field.SwitchField label="Enabled" description="A paused check keeps its history but does not run." />
              )}
            </form.AppField>
          </FieldGroup>
        </FormSection>

        {error && (
          <InlineAlert tone="bad" title="Not saved" className="mt-6">
            {error}
          </InlineAlert>
        )}
      </div>

      <div className="min-w-0 xl:sticky xl:top-18 xl:max-h-[calc(100dvh-6rem)] xl:self-start xl:overflow-y-auto xl:pb-4">
        <form.Subscribe selector={(state) => state.values}>
          {(values) =>
            values.kind === "heartbeat" ? (
              <InlineAlert tone="info" title="Heartbeats are tested by pinging them">
                Save the check to get its ping URL, then call it from your job. A missed ping fails the check.
              </InlineAlert>
            ) : (
              <TestPanel
                org={org}
                values={values}
                runRef={runTest}
                onAddAssertion={(assertion) =>
                  form.setFieldValue("http.assertions", (assertions) => [...assertions, assertion])
                }
              />
            )
          }
        </form.Subscribe>
      </div>

      <div className="xl:col-span-2">
        <ActionBar note={dirty ? "Unsaved changes" : undefined}>
          {onCancel && (
            <Button type="button" variant="outline" onClick={onCancel}>
              Cancel
            </Button>
          )}
          <form.Subscribe selector={(state) => state.isSubmitting}>
            {(submitting) => (
              <Button type="submit" disabled={submitting}>
                {submitting && <Spinner />}
                {submitLabel}
              </Button>
            )}
          </form.Subscribe>
        </ActionBar>
      </div>

      {proposal && (
        <Dialog open={reviewing} onOpenChange={setReviewing}>
          <DialogContent className="sm:max-w-5xl">
            <DialogHeader>
              <DialogTitle>The proposed repair</DialogTitle>
              <DialogDescription>The script as it is on the left, with the repair on the right.</DialogDescription>
            </DialogHeader>
            <form.Subscribe selector={(state) => state.values.browser.script}>
              {(script) => <CodeDiff before={script} after={proposal} language="typescript" className="max-h-[60vh]" />}
            </form.Subscribe>
            <DialogFooter>
              <Button type="button" variant="outline" onClick={() => setReviewing(false)}>
                Keep the current script
              </Button>
              <Button
                type="button"
                onClick={() => {
                  form.setFieldValue("browser.script", proposal);
                  setApplied(true);
                  setReviewing(false);
                }}
              >
                Apply the repair
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description="The changes to this check are lost if you leave now."
      />
    </form>
  );
}
