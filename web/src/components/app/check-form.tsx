import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useMemo, useState } from "react";
import { useStore } from "@tanstack/react-form";
import { FlaskConical, Plus, Trash2 } from "lucide-react";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { jobQuery, locationsQuery, projectsQuery, secretsQuery, usageQuery } from "#/api/queries";
import { CodeEditor } from "#/components/app/code/code-editor";
import { languageOf } from "#/components/app/code/languages";
import { typescriptIntelligence } from "#/components/app/code/ts/typescript";
import { ActionBar, FormSection, useAppForm, withForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { RunResult } from "#/components/app/run-result";
import { KindIcon, kindLabel } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Switch } from "#/components/ui/switch";

type Assertion = Schemas["Assertion"];
type Header = Schemas["Header"];
type Budget = Schemas["Budget"];

export type CheckValues = {
  kind: CheckKind;
  name: string;
  projectId: string;
  enabled: boolean;
  intervalSeconds: number;
  timeoutMs: number;
  retries: number;
  degradedMs: number | undefined;
  failureThreshold: number;
  recoveryThreshold: number;
  tags: string;
  locations: string[];
  http: {
    method: string;
    url: string;
    headers: Header[];
    body: string;
    followRedirects: boolean;
    verifyTls: boolean;
    assertions: Assertion[];
  };
  tcp: { host: string; port: number };
  browser: { script: string; browser: "chromium" | "firefox" | "webkit" };
  performance: { url: string; device: Schemas["Device"]; budgets: Budget[] };
  heartbeat: { periodSeconds: number; graceSeconds: number };
};

const SCRIPT_INTELLIGENCE = typescriptIntelligence();

const SCRIPT = `import { test, expect } from '@ferridriver/test';

test('home page loads', async ({ page }) => {
  await page.goto('https://example.com/');
  await expect(page).toHaveTitle(/Example/);
});
`;

export function defaults(projectId: string, locations: string[]): CheckValues {
  return {
    kind: "http",
    name: "",
    projectId,
    enabled: true,
    intervalSeconds: 300,
    timeoutMs: 10_000,
    retries: 0,
    degradedMs: undefined,
    failureThreshold: 1,
    recoveryThreshold: 1,
    tags: "",
    locations,
    http: {
      method: "GET",
      url: "https://",
      headers: [],
      body: "",
      followRedirects: true,
      verifyTls: true,
      assertions: [
        { source: "status_code", comparison: "less_than", target: "400" },
        { source: "cert_expiry_days", comparison: "greater_than", target: "14" },
      ],
    },
    tcp: { host: "", port: 443 },
    browser: { script: SCRIPT, browser: "chromium" },
    performance: {
      url: "https://",
      device: "desktop",
      budgets: [
        { metric: "lcp", max: 2500 },
        { metric: "cls", max: 0.1 },
      ],
    },
    heartbeat: { periodSeconds: 3600, graceSeconds: 300 },
  };
}

/** Seeds the form from a saved check. */
export function fromCheck(check: Schemas["Check"]): CheckValues {
  const base = defaults(check.projectId, check.locations);
  const values: CheckValues = {
    ...base,
    kind: check.kind,
    name: check.name,
    enabled: check.enabled,
    intervalSeconds: check.intervalSeconds,
    timeoutMs: check.timeoutMs,
    retries: check.retries,
    degradedMs: check.degradedMs ?? undefined,
    failureThreshold: check.failureThreshold,
    recoveryThreshold: check.recoveryThreshold,
    tags: check.tags.join(", "),
  };
  if (check.kind === "http")
    values.http = {
      method: check.config.method ?? "GET",
      url: check.config.url,
      headers: check.config.headers ?? [],
      body: check.config.body ?? "",
      followRedirects: check.config.followRedirects ?? true,
      verifyTls: check.config.verifyTls ?? true,
      assertions: check.config.assertions ?? [],
    };
  if (check.kind === "tcp") values.tcp = check.config;
  if (check.kind === "browser")
    values.browser = { script: check.config.script, browser: check.config.browser ?? "chromium" };
  if (check.kind === "performance")
    values.performance = {
      url: check.config.url,
      device: check.config.device ?? "desktop",
      budgets: check.config.budgets ?? [],
    };
  if (check.kind === "heartbeat")
    values.heartbeat = {
      periodSeconds: check.config.periodSeconds,
      graceSeconds: check.config.graceSeconds ?? 0,
    };
  return values;
}

/** The `{ kind, config }` half of the API's check input. */
export function configOf(values: CheckValues): Schemas["CheckConfig"] {
  switch (values.kind) {
    case "http":
      return {
        kind: "http",
        config: {
          ...values.http,
          headers: values.http.headers.filter((h) => h.name.trim()),
          body: values.http.body || null,
        },
      };
    case "tcp":
      return { kind: "tcp", config: values.tcp };
    case "browser":
      return { kind: "browser", config: values.browser };
    case "performance":
      return { kind: "performance", config: values.performance };
    case "heartbeat":
      return { kind: "heartbeat", config: values.heartbeat };
  }
}

export function inputFrom(values: CheckValues): Schemas["CheckInput"] {
  return {
    ...configOf(values),
    projectId: values.projectId,
    name: values.name.trim(),
    enabled: values.enabled,
    intervalSeconds: values.intervalSeconds,
    timeoutMs: values.timeoutMs,
    retries: values.retries,
    degradedMs: values.degradedMs ?? null,
    failureThreshold: values.failureThreshold,
    recoveryThreshold: values.recoveryThreshold,
    tags: values.tags
      .split(",")
      .map((tag) => tag.trim())
      .filter(Boolean),
    locations: values.locations,
  };
}

const INTERVALS = [
  [30, "30 seconds"],
  [60, "1 minute"],
  [120, "2 minutes"],
  [300, "5 minutes"],
  [600, "10 minutes"],
  [900, "15 minutes"],
  [1800, "30 minutes"],
  [3600, "1 hour"],
  [21_600, "6 hours"],
  [86_400, "1 day"],
] as const;

const SOURCES: { value: Assertion["source"]; label: string; property?: string }[] = [
  { value: "status_code", label: "Status code" },
  { value: "response_time", label: "Response time (ms)" },
  { value: "header", label: "Header", property: "Header name" },
  { value: "json_body", label: "JSON body", property: "$.path" },
  { value: "body", label: "Body text" },
  { value: "cert_expiry_days", label: "Certificate expires in (days)" },
];

const COMPARISONS: { value: Assertion["comparison"]; label: string }[] = [
  { value: "equals", label: "equals" },
  { value: "not_equals", label: "does not equal" },
  { value: "less_than", label: "is less than" },
  { value: "greater_than", label: "is greater than" },
  { value: "contains", label: "contains" },
  { value: "not_contains", label: "does not contain" },
  { value: "matches", label: "matches regex" },
  { value: "is_empty", label: "is empty" },
  { value: "not_empty", label: "is not empty" },
];

const TARGET: Record<CheckKind, { title: string; description: string }> = {
  http: { title: "Request", description: "The request to send, and what the response must satisfy." },
  tcp: { title: "Connection", description: "The host and port to open a connection to." },
  browser: { title: "Script", description: "A browser test that passes when the journey works." },
  performance: { title: "Page", description: "The page to load, and the Web Vitals budgets it must meet." },
  heartbeat: { title: "Heartbeat", description: "How often your job pings, and how late it may be." },
};

function TestRun({ org, values }: { org: string; values: CheckValues }) {
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const [location, setLocation] = useState(values.locations[0] ?? locations[0]?.id ?? "");
  const [job, setJob] = useState<string>();
  const [error, setError] = useState<string>();
  const [starting, setStarting] = useState(false);
  const result = useQuery({
    ...jobQuery(org, job ?? ""),
    enabled: Boolean(job),
    refetchInterval: (query) => (query.state.data?.status === "done" ? false : 1000),
  });
  const start = async () => {
    setError(undefined);
    setStarting(true);
    try {
      const created = await unwrap(
        api.POST("/api/v1/orgs/{org}/checks/test", {
          params: { path: { org } },
          body: {
            ...configOf(values),
            locationId: location,
            timeoutMs: values.timeoutMs,
            projectId: values.projectId,
          },
        }),
      );
      setJob(created.id);
    } catch (cause) {
      setError(errorMessage(cause));
    } finally {
      setStarting(false);
    }
  };
  const running = Boolean(job) && result.data?.status !== "done";
  const report = result.data?.result as Schemas["RunReport"] | undefined;
  return (
    <section aria-labelledby="try-it">
      <h2 id="try-it" className="flex items-center gap-2 type-heading">
        <FlaskConical className="size-4 text-muted-foreground" /> Try it
      </h2>
      <p className="mt-0.5 text-muted-foreground">Run this definition once, without saving it.</p>
      <div className="mt-3 flex flex-col gap-4 rounded-lg border bg-card p-4">
        <div className="flex gap-2">
          <Select value={location} onValueChange={setLocation}>
            <SelectTrigger aria-label="Test location" className="flex-1">
              <SelectValue placeholder="Location" />
            </SelectTrigger>
            <SelectContent>
              {locations.map((l) => (
                <SelectItem key={l.id} value={l.id}>
                  {l.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button
            type="button"
            variant="outline"
            onClick={() => void start()}
            disabled={starting || running || !location}
          >
            {(starting || running) && <Spinner />}
            {running ? "Running" : "Run test"}
          </Button>
        </div>
        {error && <p className="text-destructive-foreground">{error}</p>}
        {running && result.data?.status === "queued" && (
          <p className="text-muted-foreground">Waiting for a runner in this location…</p>
        )}
        {report && <RunResult report={report} />}
      </div>
    </section>
  );
}

export function CheckForm({
  org,
  initial,
  submitLabel,
  onSubmit,
  lockKind = false,
  onCancel,
}: {
  org: string;
  initial: CheckValues;
  submitLabel: string;
  onSubmit: (input: Schemas["CheckInput"]) => Promise<void>;
  lockKind?: boolean;
  onCancel?: () => void;
}) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const limits = useQuery(usageQuery(org)).data?.limits;
  const minInterval = (kind: CheckKind) =>
    kind === "browser" || kind === "performance"
      ? (limits?.minBrowserIntervalSeconds ?? 0)
      : (limits?.minIntervalSeconds ?? 0);
  const secrets = useQuery(secretsQuery(org)).data;
  const [error, setError] = useState<string>();
  // Callers rebuild `initial` on every render, and the form resets whenever
  // its defaults change, so a live update or any parent render would wipe
  // what the user has typed. The form starts from the values it mounted with.
  const [start] = useState(initial);
  const form = useAppForm({
    defaultValues: start,
    onSubmit: async ({ value }) => {
      setError(undefined);
      if (!value.name.trim()) return setError("Give the check a name.");
      if (value.kind !== "heartbeat" && value.locations.length === 0) return setError("Pick at least one location.");
      try {
        await onSubmit(inputFrom(value));
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });

  const projectId = useStore(form.store, (state) => state.values.projectId);
  const secretNames = useMemo(
    () => (secrets ?? []).filter((s) => !s.projectId || s.projectId === projectId).map((s) => s.name),
    [secrets, projectId],
  );

  return (
    <form
      method="post"
      className="grid grid-cols-1 gap-x-8 gap-y-8 xl:grid-cols-[minmax(0,1fr)_340px]"
      onSubmit={(event) => {
        event.preventDefault();
        void form.handleSubmit();
      }}
    >
      <div className="min-w-0 max-w-[720px]">
        <FormSection title="Check" description="What kind of check, and what to call it.">
          <FieldGroup>
            <form.Field
              name="kind"
              listeners={{
                // A kind with a longer minimum interval moves the schedule up to it.
                onChange: ({ value }) => {
                  const floor = minInterval(value);
                  if (form.getFieldValue("intervalSeconds") < floor) form.setFieldValue("intervalSeconds", floor);
                },
              }}
            >
              {(field) => (
                <FieldSet>
                  <FieldLegend variant="label">Kind</FieldLegend>
                  <RadioGroup
                    className="grid grid-cols-2 gap-2 sm:grid-cols-3"
                    value={field.state.value}
                    onValueChange={(value) => field.handleChange(value as CheckKind)}
                    disabled={lockKind}
                  >
                    {(["http", "tcp", "browser", "performance", "heartbeat"] as const).map((kind) => (
                      <FieldLabel key={kind} htmlFor={`kind-${kind}`} className="cursor-pointer">
                        <Field orientation="horizontal">
                          <RadioGroupItem value={kind} id={`kind-${kind}`} />
                          <KindIcon kind={kind} />
                          <span>{kindLabel(kind)}</span>
                        </Field>
                      </FieldLabel>
                    ))}
                  </RadioGroup>
                </FieldSet>
              )}
            </form.Field>
            <div className="grid gap-4 md:grid-cols-2">
              <form.AppField name="name">
                {(field) => <field.TextField label="Name" placeholder="Checkout API" />}
              </form.AppField>
              <form.Field name="projectId">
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
          </FieldGroup>
        </FormSection>

        <form.Subscribe selector={(state) => state.values.kind}>
          {(kind) => (
            <FormSection title={TARGET[kind].title} description={TARGET[kind].description}>
              {kind === "http" && <HttpFields form={form} secretNames={secretNames} />}
              {kind === "tcp" && (
                <div className="grid gap-4 md:grid-cols-[1fr_140px]">
                  <form.AppField name="tcp.host">
                    {(field) => <field.TextField label="Host" placeholder="db.example.com" />}
                  </form.AppField>
                  <form.AppField name="tcp.port">
                    {(field) => <field.NumberField label="Port" min={1} max={65535} />}
                  </form.AppField>
                </div>
              )}
              {kind === "browser" && (
                <FieldGroup>
                  <form.Field name="browser.browser">
                    {(field) => (
                      <Field>
                        <FieldLabel>Browser</FieldLabel>
                        <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as "chromium")}>
                          <SelectTrigger aria-label="Browser" className="w-48">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            <SelectItem value="chromium">Chromium</SelectItem>
                            <SelectItem value="firefox">Firefox</SelectItem>
                            <SelectItem value="webkit">WebKit</SelectItem>
                          </SelectContent>
                        </Select>
                      </Field>
                    )}
                  </form.Field>
                  <form.Field name="browser.script">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="script">Script</FieldLabel>
                        <CodeEditor
                          id="script"
                          language="typescript"
                          value={field.state.value}
                          onChange={field.handleChange}
                          variables={secretNames}
                          extensions={SCRIPT_INTELLIGENCE}
                          className="h-[28rem]"
                        />
                        <FieldDescription>
                          Playwright's API, run by ferridriver. Read secrets with <code>process.env.NAME</code>; type{" "}
                          <code>process.env.</code> to list them.
                        </FieldDescription>
                      </Field>
                    )}
                  </form.Field>
                </FieldGroup>
              )}
              {kind === "performance" && <PerformanceFields form={form} />}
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
          )}
        </form.Subscribe>

        <FormSection
          title="Schedule and alerting"
          description="Where it runs, how often, and when it opens an incident."
        >
          <FieldGroup>
            <form.Subscribe selector={(state) => state.values.kind}>
              {(kind) =>
                kind !== "heartbeat" && (
                  <>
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
                        </FieldSet>
                      )}
                    </form.Field>
                    <div className="grid gap-4 md:grid-cols-3">
                      <form.Field name="intervalSeconds">
                        {(field) => (
                          <Field>
                            <FieldLabel>Run every</FieldLabel>
                            <Select
                              value={String(field.state.value)}
                              onValueChange={(v) => field.handleChange(Number(v))}
                            >
                              <SelectTrigger aria-label="Run every">
                                <SelectValue />
                              </SelectTrigger>
                              <SelectContent>
                                {INTERVALS.filter(([seconds]) => seconds >= minInterval(kind)).map(
                                  ([seconds, label]) => (
                                    <SelectItem key={seconds} value={String(seconds)}>
                                      {label}
                                    </SelectItem>
                                  ),
                                )}
                              </SelectContent>
                            </Select>
                          </Field>
                        )}
                      </form.Field>
                      <form.AppField name="timeoutMs">
                        {(field) => <field.NumberField label="Timeout (ms)" min={1000} max={300000} step={1000} />}
                      </form.AppField>
                      <form.AppField name="degradedMs">
                        {(field) => <field.NumberField label="Degraded above (ms)" min={1} placeholder="Off" />}
                      </form.AppField>
                    </div>
                  </>
                )
              }
            </form.Subscribe>
            <div className="grid gap-4 md:grid-cols-3">
              <form.AppField name="retries">
                {(field) => (
                  <field.NumberField label="Retries" min={0} max={3} description="Before a failure counts." />
                )}
              </form.AppField>
              <form.AppField name="failureThreshold">
                {(field) => (
                  <field.NumberField label="Open incident after" min={1} max={10} description="Consecutive failures." />
                )}
              </form.AppField>
              <form.AppField name="recoveryThreshold">
                {(field) => (
                  <field.NumberField label="Resolve after" min={1} max={10} description="Consecutive passes." />
                )}
              </form.AppField>
            </div>
            <form.AppField name="tags">
              {(field) => <field.TextField label="Tags" placeholder="prod, checkout" description="Comma separated." />}
            </form.AppField>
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
      <div className="min-w-0 xl:sticky xl:top-18 xl:self-start">
        <form.Subscribe selector={(state) => state.values}>
          {(values) => (values.kind === "heartbeat" ? null : <TestRun org={org} values={values} />)}
        </form.Subscribe>
      </div>
      <div className="xl:col-span-2">
        <ActionBar>
          {onCancel && (
            <Button type="button" variant="outline" onClick={onCancel}>
              Cancel
            </Button>
          )}
          <form.AppForm>
            <form.SubmitButton>{submitLabel}</form.SubmitButton>
          </form.AppForm>
        </ActionBar>
      </div>
    </form>
  );
}

const HttpFields = withForm({
  defaultValues: defaults("", []),
  props: { secretNames: [] as readonly string[] },
  render: function HttpFields({ form, secretNames }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 md:grid-cols-[120px_1fr]">
          <form.Field name="http.method">
            {(field) => (
              <Field>
                <FieldLabel>Method</FieldLabel>
                <Select value={field.state.value} onValueChange={field.handleChange}>
                  <SelectTrigger aria-label="Method">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"].map((method) => (
                      <SelectItem key={method} value={method}>
                        {method}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.AppField name="http.url">
            {(field) => (
              <field.TextField
                label="URL"
                placeholder="https://api.example.com/health"
                description="Use {{SECRET_NAME}} to insert a secret."
              />
            )}
          </form.AppField>
        </div>

        <form.Field name="http.headers" mode="array">
          {(headers) => (
            <FieldSet>
              <FieldLegend variant="label">Headers</FieldLegend>
              {headers.state.value.map((_, index) => (
                <div key={index} className="flex gap-2">
                  <form.Field name={`http.headers[${index}].name`}>
                    {(field) => (
                      <Input
                        aria-label={`Header ${index + 1} name`}
                        placeholder="Authorization"
                        value={field.state.value}
                        onChange={(e) => field.handleChange(e.target.value)}
                      />
                    )}
                  </form.Field>
                  <form.Field name={`http.headers[${index}].value`}>
                    {(field) => (
                      <Input
                        aria-label={`Header ${index + 1} value`}
                        placeholder="Bearer {{API_TOKEN}}"
                        value={field.state.value}
                        onChange={(e) => field.handleChange(e.target.value)}
                      />
                    )}
                  </form.Field>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    onClick={() => headers.removeValue(index)}
                    aria-label="Remove header"
                  >
                    <Trash2 />
                  </Button>
                </div>
              ))}
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="w-fit"
                onClick={() => headers.pushValue({ name: "", value: "" })}
              >
                <Plus /> Header
              </Button>
            </FieldSet>
          )}
        </form.Field>

        <form.Subscribe selector={(state) => state.values.http.method}>
          {(method) =>
            !["GET", "HEAD"].includes(method) && (
              <form.Field name="http.body">
                {(field) => (
                  <form.Subscribe selector={(state) => state.values.http.headers}>
                    {(headers) => (
                      <Field>
                        <FieldLabel htmlFor="http-body">Body</FieldLabel>
                        <CodeEditor
                          id="http-body"
                          language={languageOf(
                            headers.find((h) => h.name.trim().toLowerCase() === "content-type")?.value,
                            field.state.value,
                          )}
                          value={field.state.value}
                          onChange={field.handleChange}
                          variables={secretNames}
                          lineNumbers={false}
                          className="h-40"
                        />
                        <FieldDescription>
                          Type <code>{"{{"}</code> to insert a secret.
                        </FieldDescription>
                      </Field>
                    )}
                  </form.Subscribe>
                )}
              </form.Field>
            )
          }
        </form.Subscribe>

        <form.Field name="http.assertions" mode="array">
          {(assertions) => (
            <FieldSet>
              <FieldLegend variant="label">Assertions</FieldLegend>
              <FieldDescription>The check fails when any of these does not hold.</FieldDescription>
              {assertions.state.value.map((assertion, index) => {
                const source = SOURCES.find((s) => s.value === assertion.source);
                const needsTarget = !["is_empty", "not_empty"].includes(assertion.comparison);
                return (
                  <div key={index} className="flex flex-wrap gap-2">
                    <form.Field name={`http.assertions[${index}].source`}>
                      {(field) => (
                        <Select
                          value={field.state.value}
                          onValueChange={(v) => field.handleChange(v as Assertion["source"])}
                        >
                          <SelectTrigger aria-label={`Assertion ${index + 1} source`} className="w-52">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {SOURCES.map((s) => (
                              <SelectItem key={s.value} value={s.value}>
                                {s.label}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      )}
                    </form.Field>
                    {source?.property && (
                      <form.Field name={`http.assertions[${index}].property`}>
                        {(field) => (
                          <Input
                            aria-label={`Assertion ${index + 1} ${source.property}`}
                            className="w-40"
                            placeholder={source.property}
                            value={field.state.value ?? ""}
                            onChange={(e) => field.handleChange(e.target.value)}
                          />
                        )}
                      </form.Field>
                    )}
                    <form.Field name={`http.assertions[${index}].comparison`}>
                      {(field) => (
                        <Select
                          value={field.state.value}
                          onValueChange={(v) => field.handleChange(v as Assertion["comparison"])}
                        >
                          <SelectTrigger aria-label={`Assertion ${index + 1} comparison`} className="w-44">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {COMPARISONS.map((c) => (
                              <SelectItem key={c.value} value={c.value}>
                                {c.label}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      )}
                    </form.Field>
                    {needsTarget && (
                      <form.Field name={`http.assertions[${index}].target`}>
                        {(field) => (
                          <Input
                            aria-label={`Assertion ${index + 1} target`}
                            className="w-36 flex-1"
                            value={field.state.value ?? ""}
                            onChange={(e) => field.handleChange(e.target.value)}
                          />
                        )}
                      </form.Field>
                    )}
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      onClick={() => assertions.removeValue(index)}
                      aria-label="Remove assertion"
                    >
                      <Trash2 />
                    </Button>
                  </div>
                );
              })}
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="w-fit"
                onClick={() =>
                  assertions.pushValue({
                    source: "status_code",
                    comparison: "equals",
                    target: "200",
                  })
                }
              >
                <Plus /> Assertion
              </Button>
            </FieldSet>
          )}
        </form.Field>

        <div className="grid gap-4 md:grid-cols-2">
          <form.Field name="http.followRedirects">
            {(field) => (
              <Field orientation="horizontal">
                <Switch id="follow" checked={field.state.value} onCheckedChange={field.handleChange} />
                <FieldLabel htmlFor="follow">Follow redirects</FieldLabel>
              </Field>
            )}
          </form.Field>
          <form.Field name="http.verifyTls">
            {(field) => (
              <Field orientation="horizontal">
                <Switch id="verify" checked={field.state.value} onCheckedChange={field.handleChange} />
                <FieldLabel htmlFor="verify">Verify TLS certificates</FieldLabel>
              </Field>
            )}
          </form.Field>
        </div>
      </FieldGroup>
    );
  },
});

const METRICS: { value: Budget["metric"]; label: string; unit: string }[] = [
  { value: "lcp", label: "Largest Contentful Paint", unit: "ms" },
  { value: "fcp", label: "First Contentful Paint", unit: "ms" },
  { value: "cls", label: "Cumulative Layout Shift", unit: "" },
  { value: "ttfb", label: "Time to first byte", unit: "ms" },
  { value: "load", label: "Load event", unit: "ms" },
  { value: "requests", label: "Requests", unit: "" },
  { value: "transfer_bytes", label: "Transfer size", unit: "bytes" },
];

const PerformanceFields = withForm({
  defaultValues: defaults("", []),
  render: function PerformanceFields({ form }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 md:grid-cols-[1fr_160px]">
          <form.AppField name="performance.url">
            {(field) => <field.TextField label="Page" placeholder="https://www.example.com/" />}
          </form.AppField>
          <form.Field name="performance.device">
            {(field) => (
              <Field>
                <FieldLabel>Device</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Schemas["Device"])}>
                  <SelectTrigger aria-label="Device">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="desktop">Desktop</SelectItem>
                    <SelectItem value="mobile">Mobile</SelectItem>
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
        </div>
        <form.Field name="performance.budgets" mode="array">
          {(budgets) => (
            <FieldSet>
              <FieldLegend variant="label">Budgets</FieldLegend>
              <FieldDescription>
                The check fails when a metric goes over its budget. Google rates LCP up to 2500 ms and CLS up to 0.1 as
                good.
              </FieldDescription>
              {budgets.state.value.map((budget, index) => (
                <div key={index} className="flex gap-2">
                  <form.Field name={`performance.budgets[${index}].metric`}>
                    {(field) => (
                      <Select
                        value={field.state.value}
                        onValueChange={(v) => field.handleChange(v as Budget["metric"])}
                      >
                        <SelectTrigger aria-label={`Budget ${index + 1} metric`} className="w-64">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {METRICS.map((metric) => (
                            <SelectItem key={metric.value} value={metric.value}>
                              {metric.label}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    )}
                  </form.Field>
                  <form.Field name={`performance.budgets[${index}].max`}>
                    {(field) => (
                      <Input
                        aria-label={`Budget ${index + 1} maximum`}
                        type="number"
                        step="any"
                        className="w-36"
                        value={field.state.value}
                        onChange={(e) => field.handleChange(Number(e.target.value))}
                      />
                    )}
                  </form.Field>
                  <span className="self-center text-muted-foreground">
                    {METRICS.find((m) => m.value === budget.metric)?.unit}
                  </span>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    onClick={() => budgets.removeValue(index)}
                    aria-label="Remove budget"
                  >
                    <Trash2 />
                  </Button>
                </div>
              ))}
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="w-fit"
                onClick={() => budgets.pushValue({ metric: "fcp", max: 1800 })}
              >
                <Plus /> Budget
              </Button>
            </FieldSet>
          )}
        </form.Field>
      </FieldGroup>
    );
  },
});
