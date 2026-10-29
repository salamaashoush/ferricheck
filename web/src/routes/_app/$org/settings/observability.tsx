import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelsQuery, keys, observabilityQuery } from "#/api/queries";
import { HeaderRows } from "#/components/app/check-form/shared";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldSet, FieldLegend } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/observability")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(observabilityQuery(params.org)),
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
    ]),
  staticData: { crumb: "Observability" },
  head: () => ({ meta: [{ title: "Observability · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Observability,
});

type Header = { name: string; value: string };
type Settings = Schemas["ObservabilitySettings"];
type Body = Schemas["ObservabilityInput"];

/**
 * The API replaces every setting at once, so a card sends the saved values
 * of the others beside its own. Leaving out the OTLP headers keeps them.
 */
function savedInput(settings: Settings): Body {
  return {
    tracePropagation: settings.tracePropagation,
    traceState: settings.traceState ?? null,
    traceUrlTemplate: settings.traceUrlTemplate ?? null,
    otlp: settings.otlp ? { endpoint: settings.otlp.endpoint } : null,
    platformAlertChannelIds: settings.platformAlertChannelIds,
  };
}

function useSaveObservability(org: string, settings: Settings, success: string, onSaved: (saved: Settings) => void) {
  return useAction(
    (changes: Partial<Body>) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/observability", {
          params: { path: { org } },
          body: { ...savedInput(settings), ...changes },
        }),
      ),
    { success, invalidates: [[...keys.org(org), "observability"]], onSuccess: onSaved, inline: true },
  );
}

const correlationOf = (settings: Settings) => ({
  propagation: settings.tracePropagation,
  traceState: settings.traceState ?? "",
  template: settings.traceUrlTemplate ?? "",
});

function TraceCorrelation({ org, settings }: { org: string; settings: Settings }) {
  const { draft, update, dirty, commit } = useDraft(correlationOf(settings));
  const save = useSaveObservability(org, settings, "Trace correlation saved", (saved) => commit(correlationOf(saved)));
  return (
    <SettingsCard
      title="Trace correlation"
      description="Each run gets its own trace id, sent to the target so its spans join the run's trace."
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate({
            tracePropagation: draft.propagation,
            traceState: draft.traceState.trim() || null,
            traceUrlTemplate: draft.template.trim() || null,
          }),
      }}
      error={save.error}
      errorTitle="Trace correlation not saved"
    >
      <Field orientation="horizontal">
        <Switch
          id="propagation"
          checked={draft.propagation}
          onCheckedChange={(propagation) => update({ propagation })}
        />
        <FieldLabel htmlFor="propagation">
          Send a W3C <code className="font-mono type-meta">traceparent</code> with HTTP and multistep requests
        </FieldLabel>
      </Field>
      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel htmlFor="trace-url">Trace link</FieldLabel>
          <Input
            id="trace-url"
            placeholder="https://tracing.example.com/trace/{traceId}"
            className="font-mono text-xs"
            value={draft.template}
            onChange={(e) => update({ template: e.target.value })}
          />
          <FieldDescription>
            The run page links its trace here; <code>{"{traceId}"}</code> is replaced.
          </FieldDescription>
        </Field>
        <Field>
          <FieldLabel htmlFor="trace-state">tracestate</FieldLabel>
          <Input
            id="trace-state"
            placeholder="acme=synthetic"
            className="font-mono text-xs"
            value={draft.traceState}
            onChange={(e) => update({ traceState: e.target.value })}
          />
          <FieldDescription>Optional; sent beside the traceparent, for sampling rules.</FieldDescription>
        </Field>
      </div>
    </SettingsCard>
  );
}

const exportOf = (settings: Settings) => ({
  exporting: settings.otlp != null,
  endpoint: settings.otlp?.endpoint ?? "",
  headers: [] as Header[],
  clearHeaders: false,
});

function OpenTelemetryExport({ org, settings }: { org: string; settings: Settings }) {
  const { draft, update, dirty, commit } = useDraft(exportOf(settings));
  const save = useSaveObservability(org, settings, "Export saved", (saved) => commit(exportOf(saved)));
  const stored = settings.otlp?.headerNames ?? [];
  const lastExport = settings.otlp?.lastExport;
  const onSave = () => {
    const given = draft.headers.filter((h) => h.name.trim());
    const replaced = given.length > 0 || draft.clearHeaders;
    save.mutate({
      otlp: draft.exporting
        ? {
            endpoint: draft.endpoint.trim(),
            headers: replaced ? Object.fromEntries(given.map((h) => [h.name.trim(), h.value])) : undefined,
          }
        : null,
    });
  };
  return (
    <SettingsCard
      title="OpenTelemetry export"
      description="One span per run, with its check, location, status and timings, sent over OTLP/HTTP and retried while the collector is unreachable."
      save={{ dirty, pending: save.isPending, onSave }}
      error={save.error}
      errorTitle="Export not saved"
    >
      <Field orientation="horizontal">
        <Switch id="exporting" checked={draft.exporting} onCheckedChange={(exporting) => update({ exporting })} />
        <FieldLabel htmlFor="exporting">Export runs as spans</FieldLabel>
      </Field>
      {draft.exporting && (
        <>
          <Field>
            <FieldLabel htmlFor="otlp-endpoint">Collector endpoint</FieldLabel>
            <Input
              id="otlp-endpoint"
              placeholder="https://otel.example.com"
              className="font-mono text-xs"
              value={draft.endpoint}
              onChange={(e) => update({ endpoint: e.target.value })}
            />
            <FieldDescription>
              A base URL gets <code>/v1/traces</code> added, as <code>OTEL_EXPORTER_OTLP_ENDPOINT</code> would.
            </FieldDescription>
          </Field>
          <FieldSet>
            <FieldLegend variant="label">Headers</FieldLegend>
            <FieldDescription>
              {stored.length > 0 && !draft.clearHeaders
                ? `Sending ${stored.join(", ")}. Values are never shown again; headers added here replace them.`
                : "Sent with every export, such as an API key. Values are never shown again."}
            </FieldDescription>
            <HeaderRows
              label="Header"
              headers={draft.headers}
              onChange={(headers) => update({ headers })}
              valuePlaceholder="API key"
            />
            {stored.length > 0 && !draft.clearHeaders && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="w-fit"
                onClick={() => update({ clearHeaders: true })}
              >
                Stop sending the stored headers
              </Button>
            )}
          </FieldSet>
          {lastExport && (
            <InlineAlert
              tone={lastExport.status === "failed" ? "bad" : lastExport.status === "pending" ? "warn" : "ok"}
              title={
                lastExport.status === "sent" ? (
                  <>
                    Last span delivered <Timestamp iso={lastExport.createdAt} />
                  </>
                ) : lastExport.status === "pending" ? (
                  `Retrying the last span, attempt ${lastExport.attempts}`
                ) : (
                  "The collector refused the last span"
                )
              }
            >
              {lastExport.lastError ?? undefined}
            </InlineAlert>
          )}
        </>
      )}
    </SettingsCard>
  );
}

function LocationAlerts({
  org,
  settings,
  channels,
}: {
  org: string;
  settings: Settings;
  channels: Schemas["Channel"][];
}) {
  const { draft, setDraft, dirty, commit } = useDraft(settings.platformAlertChannelIds);
  const save = useSaveObservability(org, settings, "Location alerts saved", (saved) =>
    commit(saved.platformAlertChannelIds),
  );
  return (
    <SettingsCard
      title="Location alerts"
      description="When a private location has had no runner online for its alert delay, or a runner is older than ferricheck, these channels hear about it. With none chosen, owners and admins are emailed."
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate({ platformAlertChannelIds: draft }) }}
      error={save.error}
      errorTitle="Location alerts not saved"
    >
      {channels.length === 0 ? (
        <p className="text-muted-foreground">No channels yet; owners and admins are emailed.</p>
      ) : (
        <div className="flex flex-col gap-2">
          {channels.map((channel) => (
            <Field key={channel.id} orientation="horizontal">
              <Checkbox
                id={`alert-${channel.id}`}
                checked={draft.includes(channel.id)}
                onCheckedChange={(checked) =>
                  setDraft((current) =>
                    checked === true ? [...current, channel.id] : current.filter((id) => id !== channel.id),
                  )
                }
              />
              <FieldLabel htmlFor={`alert-${channel.id}`}>
                {channel.name} <span className="text-faint">{channel.summary}</span>
              </FieldLabel>
            </Field>
          ))}
        </div>
      )}
    </SettingsCard>
  );
}

function Observability() {
  const { org } = Route.useParams();
  const { data: settings } = useSuspenseQuery(observabilityQuery(org));
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  return (
    <>
      <PageHeader
        title="Observability"
        description="Find a run in your own tracing backend, send every run to your OpenTelemetry collector, and choose who hears about your private locations."
      />
      <TraceCorrelation org={org} settings={settings} />
      <OpenTelemetryExport org={org} settings={settings} />
      <LocationAlerts org={org} settings={settings} channels={channels} />
    </>
  );
}
