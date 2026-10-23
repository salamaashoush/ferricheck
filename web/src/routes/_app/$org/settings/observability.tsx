import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import { channelsQuery, keys, observabilityQuery } from "#/api/queries";
import { HeaderRows } from "#/components/app/check-form/shared";
import { ActionBar, FormSection } from "#/components/app/form";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { Narrow, PageHeader } from "#/components/app/page";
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

function Observability() {
  const { org } = Route.useParams();
  const { data: settings } = useSuspenseQuery(observabilityQuery(org));
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const [propagation, setPropagation] = useState(settings.tracePropagation);
  const [traceState, setTraceState] = useState(settings.traceState ?? "");
  const [template, setTemplate] = useState(settings.traceUrlTemplate ?? "");
  const [exporting, setExporting] = useState(settings.otlp != null);
  const [endpoint, setEndpoint] = useState(settings.otlp?.endpoint ?? "");
  const [headers, setHeaders] = useState<Header[]>([]);
  const [clearHeaders, setClearHeaders] = useState(false);
  const [alertChannels, setAlertChannels] = useState<string[]>(settings.platformAlertChannelIds);
  const stored = settings.otlp?.headerNames ?? [];
  const lastExport = settings.otlp?.lastExport;

  const save = useAction(
    () => {
      const given = headers.filter((h) => h.name.trim());
      const replaced = given.length > 0 || clearHeaders;
      return unwrap(
        api.PUT("/api/v1/orgs/{org}/observability", {
          params: { path: { org } },
          body: {
            tracePropagation: propagation,
            traceState: traceState.trim() || null,
            traceUrlTemplate: template.trim() || null,
            otlp: exporting
              ? {
                  endpoint: endpoint.trim(),
                  headers: replaced ? Object.fromEntries(given.map((h) => [h.name.trim(), h.value])) : undefined,
                }
              : null,
            platformAlertChannelIds: alertChannels,
          },
        }),
      );
    },
    {
      success: "Saved",
      invalidates: [[...keys.org(org), "observability"]],
      onSuccess: () => {
        setHeaders([]);
        setClearHeaders(false);
      },
      inline: true,
    },
  );

  return (
    <Narrow>
      <PageHeader
        title="Observability"
        description="Find a run in your own tracing backend, send every run to your OpenTelemetry collector, and choose who hears about your private locations."
      />
      <form
        method="post"
        onSubmit={(event) => {
          event.preventDefault();
          save.mutate(undefined);
        }}
      >
        <FormSection
          title="Trace correlation"
          description="Each run gets its own trace id, sent to the target so its spans join the run's trace."
        >
          <Field orientation="horizontal">
            <Switch id="propagation" checked={propagation} onCheckedChange={setPropagation} />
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
                value={template}
                onChange={(e) => setTemplate(e.target.value)}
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
                value={traceState}
                onChange={(e) => setTraceState(e.target.value)}
              />
              <FieldDescription>Optional; sent beside the traceparent, for sampling rules.</FieldDescription>
            </Field>
          </div>
        </FormSection>

        <FormSection
          title="OpenTelemetry export"
          description="One span per run, with its check, location, status and timings, sent over OTLP/HTTP and retried while the collector is unreachable."
        >
          <Field orientation="horizontal">
            <Switch id="exporting" checked={exporting} onCheckedChange={setExporting} />
            <FieldLabel htmlFor="exporting">Export runs as spans</FieldLabel>
          </Field>
          {exporting && (
            <>
              <Field>
                <FieldLabel htmlFor="otlp-endpoint">Collector endpoint</FieldLabel>
                <Input
                  id="otlp-endpoint"
                  placeholder="https://otel.example.com"
                  className="font-mono text-xs"
                  value={endpoint}
                  onChange={(e) => setEndpoint(e.target.value)}
                />
                <FieldDescription>
                  A base URL gets <code>/v1/traces</code> added, as <code>OTEL_EXPORTER_OTLP_ENDPOINT</code> would.
                </FieldDescription>
              </Field>
              <FieldSet>
                <FieldLegend variant="label">Headers</FieldLegend>
                <FieldDescription>
                  {stored.length > 0 && !clearHeaders
                    ? `Sending ${stored.join(", ")}. Values are never shown again; headers added here replace them.`
                    : "Sent with every export, such as an API key. Values are never shown again."}
                </FieldDescription>
                <HeaderRows label="Header" headers={headers} onChange={setHeaders} valuePlaceholder="API key" />
                {stored.length > 0 && !clearHeaders && (
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="w-fit"
                    onClick={() => setClearHeaders(true)}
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
        </FormSection>

        <FormSection
          title="Location alerts"
          description="When a private location has had no runner online for its alert delay, or a runner is older than ferricheck, these channels hear about it. With none chosen, owners and admins are emailed."
        >
          {channels.length === 0 ? (
            <p className="text-muted-foreground">No channels yet; owners and admins are emailed.</p>
          ) : (
            <div className="flex flex-col gap-2">
              {channels.map((channel) => (
                <Field key={channel.id} orientation="horizontal">
                  <Checkbox
                    id={`alert-${channel.id}`}
                    checked={alertChannels.includes(channel.id)}
                    onCheckedChange={(checked) =>
                      setAlertChannels((current) =>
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
        </FormSection>
        <ActionError action={save} title="Settings not saved" className="mt-6" />
        <ActionBar>
          <Button type="submit" disabled={save.isPending}>
            Save
          </Button>
        </ActionBar>
      </form>
    </Narrow>
  );
}
