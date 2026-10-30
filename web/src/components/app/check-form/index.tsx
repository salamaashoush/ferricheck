import { Link } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { GitCompare, Play } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { ApiError, sentence } from "#/api/client";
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
import type { TestStatus } from "#/components/app/check-form/test-panel";
import { SectionIndex } from "#/components/app/check-form/section-index";
import { canTunnel, formField, inputFrom, labelsOf } from "#/components/app/check-form/values";
import type { CheckValues } from "#/components/app/check-form/values";
import {
  FormSection,
  clearServerErrors,
  placeError,
  retireServerError,
  showServerError,
  useAppForm,
} from "#/components/app/form";
import { Modal } from "#/components/app/dialog";
import { ActionBar, LeaveGuard } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { LocationHint, LocationStatus, locationGroups } from "#/components/app/locations";
import { SEVERITIES, kindLabel } from "#/components/app/status";
import { SegmentedControl } from "#/components/app/toolbar";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";

export { defaults, fromCheck } from "#/components/app/check-form/values";
export type { CheckValues } from "#/components/app/check-form/values";

const SCRIPT_INTELLIGENCE = { test: typescriptIntelligence("test"), script: typescriptIntelligence("script") };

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
  // Only the projects the caller may make checks in.
  const projects = useSuspenseQuery(projectsQuery(org)).data.filter((p) => p.can.includes("checks.edit"));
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
  const [testing, setTesting] = useState(false);
  const [testOpen, setTestOpen] = useState(false);
  const onTestStatus = useCallback((status: TestStatus) => setTesting(status.running), []);
  const dock = useRef<HTMLElement>(null);
  const test = () => {
    runTest.current?.();
    setTestOpen(true);
    // Below `xl` the results stack under the form, so bring them into view.
    requestAnimationFrame(() => {
      if (!window.matchMedia("(min-width: 80rem)").matches) dock.current?.scrollIntoView({ behavior: "smooth" });
    });
  };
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
          setConflict(sentence(cause.message));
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
  const runnerLabels = useStore(form.store, (state) => labelsOf(state.values).join(","));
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

  const sections = [
    { id: "details", label: "Details" },
    { id: "target", label: TARGET[kind].title },
    ...(kind !== "heartbeat" ? [{ id: "variables", label: "Variables" }] : []),
    ...(kind === "browser" || kind === "performance" || kind === "accessibility"
      ? [{ id: "evidence", label: "Evidence" }]
      : []),
    ...(kind === "browser" ? [{ id: "visual", label: "Visual comparisons" }] : []),
    ...(kind !== "heartbeat" ? [{ id: "schedule", label: "Schedule" }] : []),
    { id: "alerting", label: "Alerting" },
  ];
  // Code needs the width; fields read best at a measure. The results dock
  // beside either once a test runs, and the index gives way to them.
  const wide = kind === "browser";

  return (
    <form
      method="post"
      noValidate
      className={cn(
        "grid grid-cols-1 gap-x-10 gap-y-8",
        testOpen
          ? "xl:grid-cols-[minmax(0,1fr)_400px] 2xl:grid-cols-[minmax(0,1fr)_460px]"
          : wide
            ? "xl:grid-cols-[180px_minmax(0,1fr)]"
            : "xl:grid-cols-[180px_minmax(0,720px)]",
      )}
      onSubmit={(event) => {
        event.preventDefault();
        clearServerErrors(form);
        void form.handleSubmit();
      }}
    >
      {!testOpen && <SectionIndex sections={sections} />}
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

        <FormSection id="details" title="Details" description="What to call it, and where its values come from.">
          <FieldGroup>
            <form.AppField name="name">
              {(field) => <field.TextField label="Name" placeholder="Checkout API" />}
            </form.AppField>
            <div className="grid gap-4 @xl:grid-cols-2">
              {projects.length > 1 && (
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
                      <FieldDescription>
                        Holds the variables and secrets, environments, browser files, CI access and alert routes its
                        checks use.
                      </FieldDescription>
                    </Field>
                  )}
                </form.Field>
              )}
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
                          ? "Its values override the project's."
                          : "The project has none yet."}
                      </FieldDescription>
                    )}
                  </Field>
                )}
              </form.Field>
            </div>
            <form.AppField name="tags">
              {(field) => (
                <field.TextField
                  label="Tags"
                  placeholder="prod, checkout"
                  description="Comma separated. Maintenance windows, alert routes and CI runs can select checks by tag."
                />
              )}
            </form.AppField>
            <form.AppField name="enabled">
              {(field) => (
                <field.SwitchField label="Enabled" description="A paused check keeps its history but does not run." />
              )}
            </form.AppField>
          </FieldGroup>
        </FormSection>

        <FormSection id="target" title={TARGET[kind].title} description={TARGET[kind].description}>
          {kind === "http" && <HttpFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "tcp" && <TcpFields form={form} />}
          {kind === "browser" && (
            <BrowserFields
              form={form}
              org={org}
              variables={names}
              secretNames={secretNames}
              scriptExtensions={SCRIPT_INTELLIGENCE}
              onRun={test}
              record={recordAction}
            />
          )}
          {kind === "performance" && <PerformanceFields form={form} />}
          {kind === "accessibility" && <AccessibilityFields form={form} />}
          {kind === "dns" && <DnsFields form={form} />}
          {kind === "ssl" && <SslFields form={form} secretNames={secretNames} />}
          {kind === "multistep" && <MultistepFields form={form} variables={names} secretNames={secretNames} />}
          {kind === "heartbeat" && (
            <div className="grid gap-4 @xl:grid-cols-2">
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
            id="variables"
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
            id="evidence"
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
            id="visual"
            title="Visual comparisons"
            description="How the script's toHaveScreenshot calls are judged. The first screenshot becomes the baseline, and later changes wait in the check's visual review."
          >
            <VisualFields form={form} />
          </FormSection>
        )}

        {kind !== "heartbeat" && (
          <FormSection
            id="schedule"
            title="Schedule"
            description="Where it runs, how often, and how long a run may take."
          >
            <FieldGroup>
              <form.Field name="locations">
                {(field) => (
                  <FieldSet>
                    <FieldLegend variant="label">Locations</FieldLegend>
                    <div className="flex flex-col divide-y overflow-clip rounded-md border">
                      {locationGroups(locations).map((group) => (
                        <Fragment key={group.label}>
                          {group.label && (
                            <div className="flex h-9 items-center bg-sunken px-3 type-label text-muted-foreground">
                              {group.label}
                            </div>
                          )}
                          {group.locations.map((location) => (
                            <label
                              key={location.id}
                              htmlFor={`loc-${location.id}`}
                              className="flex h-11 cursor-pointer items-center gap-3 px-3 hover:bg-muted/50"
                            >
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
                              <span className="min-w-0 flex-1 truncate font-medium">{location.name}</span>
                              {location.region && (
                                <span className="hidden shrink-0 type-meta text-muted-foreground sm:inline">
                                  {location.region}
                                </span>
                              )}
                              <span className="w-36 shrink-0 text-right type-meta">
                                <LocationStatus location={location} />
                              </span>
                            </label>
                          ))}
                        </Fragment>
                      ))}
                    </div>
                    <LocationHint
                      locations={locations.filter((l) => field.state.value.includes(l.id))}
                      labels={runnerLabels ? runnerLabels.split(",") : []}
                    />
                    <Errors meta={field.state.meta} />
                  </FieldSet>
                )}
              </form.Field>
              <form.AppField name="runnerLabels">
                {(field) => (
                  <field.TextField
                    label="Runner labels"
                    placeholder="subnet:a, gpu"
                    description="Comma separated. Only runners carrying every label take its runs, such as those inside one network."
                  />
                )}
              </form.AppField>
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
              <div className="grid gap-4 @xl:grid-cols-3">
                <form.Field name="intervalSeconds">
                  {(field) => (
                    <Field>
                      <FieldLabel>Run every</FieldLabel>
                      <Select value={String(field.state.value)} onValueChange={(v) => field.handleChange(Number(v))}>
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
                      {field.state.meta.errors.length > 0 ? (
                        <Errors meta={field.state.meta} />
                      ) : (
                        <FieldDescription>From each location.</FieldDescription>
                      )}
                    </Field>
                  )}
                </form.Field>
                <form.AppField name="timeoutMs">
                  {(field) => (
                    <field.NumberField
                      label="Timeout (ms)"
                      min={1000}
                      max={300000}
                      step={1000}
                      description="Longer runs fail."
                    />
                  )}
                </form.AppField>
                <form.AppField name="degradedMs">
                  {(field) => (
                    <field.NumberField
                      label="Degraded above (ms)"
                      min={1}
                      placeholder="Off"
                      description="Slower runs pass, degraded."
                    />
                  )}
                </form.AppField>
              </div>
              <form.Field name="tunnelId">
                {(field) => (
                  <Field>
                    <FieldLabel>Tunnel</FieldLabel>
                    <Select
                      value={(canTunnel(kind) && field.state.value) || NO_TUNNEL}
                      onValueChange={(value) => field.handleChange(value === NO_TUNNEL ? "" : value)}
                      disabled={!canTunnel(kind)}
                    >
                      <SelectTrigger
                        aria-label="Tunnel"
                        aria-invalid={field.state.meta.errors.length > 0}
                        className="@xl:max-w-sm"
                      >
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
            </FieldGroup>
          </FormSection>
        )}

        <FormSection id="alerting" title="Alerting" description="When failures open an incident, and when it resolves.">
          <FieldGroup>
            <div className="grid gap-4 @xl:grid-cols-3">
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
                          <FieldDescription>With two retries or more.</FieldDescription>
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
            <form.Subscribe selector={(state) => [state.values.kind, state.values.locations.length] as const}>
              {([kind, count]) => {
                const quorum = kind !== "heartbeat" && count > 1;
                return (
                  <div className={cn("grid gap-4", quorum ? "@xl:grid-cols-3" : "@xl:grid-cols-2")}>
                    <form.AppField name="failureThreshold">
                      {(field) => (
                        <field.NumberField
                          label="Open incident after"
                          min={1}
                          max={10}
                          description="Failures in a row."
                        />
                      )}
                    </form.AppField>
                    {quorum && (
                      <form.AppField name="locationQuorum">
                        {(field) => (
                          <field.NumberField
                            label="Failing at"
                            min={1}
                            max={count}
                            description={`Of ${count} locations.`}
                          />
                        )}
                      </form.AppField>
                    )}
                    <form.AppField name="recoveryThreshold">
                      {(field) => (
                        <field.NumberField label="Resolve after" min={1} max={10} description="Passes in a row." />
                      )}
                    </form.AppField>
                  </div>
                );
              }}
            </form.Subscribe>
            <form.Field name="severity">
              {(field) => (
                <Field>
                  <FieldLabel>Incident severity</FieldLabel>
                  <SegmentedControl
                    label="Incident severity"
                    value={field.state.value}
                    onChange={(v) => field.handleChange(v as CheckValues["severity"])}
                    items={SEVERITIES.map((s) => ({ value: s.value, label: s.label }))}
                  />
                  <FieldDescription>Where its incidents start; each can be changed on the incident.</FieldDescription>
                </Field>
              )}
            </form.Field>
          </FieldGroup>
        </FormSection>

        {error && (
          <InlineAlert tone="bad" title="Not saved" className="mt-6">
            {error}
          </InlineAlert>
        )}
      </div>

      <aside
        ref={dock}
        aria-label="Test"
        hidden={!testOpen}
        className="min-w-0 scroll-mt-20 xl:sticky xl:top-22 xl:max-h-[calc(100dvh-10rem)] xl:self-start xl:overflow-y-auto"
      >
        <div className="rounded-lg border bg-card p-5">
          <form.Subscribe selector={(state) => state.values}>
            {(values) => (
              <TestPanel
                org={org}
                values={values}
                runRef={runTest}
                onStatus={onTestStatus}
                onClose={() => setTestOpen(false)}
                onAddAssertion={(assertion) =>
                  form.setFieldValue("http.assertions", (assertions) => [...assertions, assertion])
                }
              />
            )}
          </form.Subscribe>
        </div>
      </aside>

      <ActionBar wide dirty={dirty}>
        {onCancel && (
          <Button type="button" variant="outline" onClick={onCancel}>
            Cancel
          </Button>
        )}
        {kind !== "heartbeat" && (
          <Button type="button" variant="outline" onClick={test} disabled={testing}>
            {testing ? <Spinner /> : <Play />}
            Run test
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

      {proposal && (
        <Modal
          open={reviewing}
          onOpenChange={setReviewing}
          size="lg"
          title="The proposed repair"
          description="The script as it is on the left, with the repair on the right."
          footer={
            <>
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
            </>
          }
        >
          <form.Subscribe selector={(state) => state.values.browser.script}>
            {(script) => <CodeDiff before={script} after={proposal} language="typescript" className="max-h-[60vh]" />}
          </form.Subscribe>
        </Modal>
      )}

      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description="The changes to this check are lost if you leave now."
      />
    </form>
  );
}
