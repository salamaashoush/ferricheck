import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Archive, FlaskConical, Pencil, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { auditDestinationsQuery, keys, orgQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { DocsLink } from "#/components/app/docs-link";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/audit-destinations")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(auditDestinationsQuery(params.org)),
  staticData: { crumb: "Audit destinations" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: AuditDestinations,
});

type Destination = Schemas["AuditDestination"];
type Config = Schemas["DestinationConfig"];

/** Where a destination delivers, in a few words. */
function target(config: Config): string {
  if (config.kind === "s3") {
    const store = config.endpoint ? new URL(config.endpoint).host : "AWS";
    return `${config.bucket}/${config.prefix ?? ""} on ${store}`;
  }
  if (config.kind === "datadog") {
    return `${config.service ?? "ferricheck"} on ${config.site}`;
  }
  if (config.kind === "elastic") {
    return `${config.index} on ${new URL(config.url).host}`;
  }
  return new URL(config.url).host;
}

function AuditDestinations() {
  const { org } = Route.useParams();
  const { data: destinations } = useSuspenseQuery(auditDestinationsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const managing = organization.can.includes("audit_destinations.manage");
  const [editing, setEditing] = useState<Destination | "new" | undefined>();
  const invalidates = [[...keys.org(org), "audit-destinations"]];
  const toggle = useAction(
    ({ id, enabled }: { id: string; enabled: boolean }) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/audit-destinations/{id}", {
          params: { path: { org, id } },
          body: { enabled },
        }),
      ),
    { success: (saved) => (saved.enabled ? `${saved.name} switched on` : `${saved.name} paused`), invalidates },
  );
  const test = useAction(
    (id: string) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/audit-destinations/{id}/test", {
          params: { path: { org, id } },
        }),
      ),
    {
      invalidates,
      onSuccess: (result) =>
        result.delivered ? toast.success(result.message) : toast.error(`Not delivered: ${result.message}`),
    },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/audit-destinations/{id}", { params: { path: { org, id } } })),
    { success: "Destination removed", invalidates, inline: true },
  );
  const failing = destinations.filter((destination) => destination.state === "failing");
  return (
    <>
      <PageHeader
        title="Audit destinations"
        description={
          <>
            Deliver every entry of the audit log to your own archive or SIEM: a bucket gets an object an hour, Splunk
            gets acknowledged batches. <DocsLink to="/docs/administer/audit-destinations">How delivery works</DocsLink>
          </>
        }
      />
      {failing.map((destination) => (
        <InlineAlert key={destination.id} tone="bad" title={`${destination.name} is failing.`}>
          {destination.lastError} Its {destination.pending} waiting entries are kept and retried; after three days of
          failing it is paused and they are dropped.
        </InlineAlert>
      ))}
      {destinations
        .filter((destination) => destination.pausedReason)
        .map((destination) => (
          <InlineAlert key={destination.id} tone="warn" title={`${destination.name} was paused.`}>
            {destination.pausedReason === "failing"
              ? "It failed for three days on end."
              : "More entries waited for it than a destination may hold."}{" "}
            What waited was dropped, and the gap is listed below; every entry stays in the audit log to export. Switch
            it on to deliver again.
          </InlineAlert>
        ))}
      <SettingsCard
        id="destinations"
        title="Destinations"
        description="Entries written after a destination is added go to it once each, in the shape the export writes."
        headerActions={
          managing && (
            <Button size="sm" onClick={() => setEditing("new")}>
              <Plus /> Add destination
            </Button>
          )
        }
        list={
          <DataTable
            bare
            label="Audit destinations"
            rows={destinations}
            rowKey={(destination) => destination.id}
            empty={
              <EmptyState
                icon={Archive}
                variant="inline"
                title="No destinations yet."
                description="Add an S3-compatible bucket or a Splunk HTTP Event Collector."
              />
            }
            columns={[
              {
                id: "name",
                header: "Destination",
                grow: true,
                cell: (destination) => (
                  <span className="flex min-w-0 flex-col">
                    <span className="truncate font-medium">
                      {destination.name}{" "}
                      <span className="font-normal text-muted-foreground">
                        {destination.config.kind === "s3" ? "S3" : "Splunk"}
                      </span>
                    </span>
                    <Truncate className="font-mono type-meta text-muted-foreground">
                      {target(destination.config)}
                    </Truncate>
                    {destination.gaps[0] && (
                      <span className="type-meta text-muted-foreground">
                        Not delivered from <Timestamp iso={destination.gaps[0].startsAt} />
                        {destination.gaps[0].endsAt ? (
                          <>
                            {" "}
                            to <Timestamp iso={destination.gaps[0].endsAt} />
                          </>
                        ) : (
                          " on"
                        )}
                        {destination.gaps[0].dropped > 0 && `, ${destination.gaps[0].dropped} dropped`}
                      </span>
                    )}
                  </span>
                ),
              },
              {
                id: "state",
                header: "State",
                width: "w-32",
                cell: (destination) => <StatusBadge status={destination.state} />,
              },
              {
                id: "pending",
                header: "Waiting",
                hideBelow: "md",
                width: "w-24",
                cell: (destination) => <span className="text-muted-foreground">{destination.pending}</span>,
              },
              {
                id: "delivered",
                header: "Last delivered",
                align: "end",
                hideBelow: "lg",
                cell: (destination) =>
                  destination.lastDeliveredAt ? (
                    <Timestamp iso={destination.lastDeliveredAt} className="text-muted-foreground" />
                  ) : (
                    <span className="text-faint">Not yet</span>
                  ),
              },
              ...(managing
                ? [
                    {
                      id: "actions",
                      header: <span className="sr-only">Actions</span>,
                      width: "w-44",
                      cell: (destination: Destination) => (
                        <span className="flex items-center justify-end gap-1">
                          <Switch
                            aria-label={`Deliver to ${destination.name}`}
                            checked={destination.enabled}
                            onCheckedChange={(enabled) => toggle.mutate({ id: destination.id, enabled })}
                          />
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-label={`Send a test entry to ${destination.name}`}
                            disabled={test.isPending}
                            onClick={() => test.mutate(destination.id)}
                          >
                            <FlaskConical />
                          </Button>
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-label={`Edit ${destination.name}`}
                            onClick={() => setEditing(destination)}
                          >
                            <Pencil />
                          </Button>
                          <ConfirmDialog
                            title={`Remove ${destination.name}?`}
                            description={`Its ${destination.pending} waiting entries are dropped with it; what it delivered stays where it is.`}
                            action="Remove destination"
                            destructive
                            onConfirm={() => remove.mutateAsync(destination.id)}
                          >
                            <Button variant="ghost" size="icon-sm" aria-label={`Remove ${destination.name}`}>
                              <Trash2 />
                            </Button>
                          </ConfirmDialog>
                        </span>
                      ),
                    },
                  ]
                : []),
            ]}
          />
        }
      />
      {destinations
        .filter((destination) => destination.recent.length > 0)
        .map((destination) => (
          <SettingsCard
            key={destination.id}
            id={`recent-${destination.id}`}
            title={`Last delivered to ${destination.name}`}
            list={
              <DataTable
                bare
                label={`Last delivered to ${destination.name}`}
                rows={destination.recent}
                rowKey={(batch) => `${batch.objectKey ?? ""}${batch.deliveredAt ?? ""}`}
                columns={[
                  {
                    id: "what",
                    header: destination.config.kind === "s3" ? "Object" : "Batch",
                    grow: true,
                    cell: (batch) => (
                      <Truncate className="font-mono type-meta">
                        {batch.objectKey ?? `${batch.entries} events`}
                      </Truncate>
                    ),
                  },
                  { id: "entries", header: "Entries", width: "w-24", cell: (batch) => batch.entries },
                  {
                    id: "at",
                    header: "Delivered",
                    align: "end",
                    cell: (batch) =>
                      batch.deliveredAt && <Timestamp iso={batch.deliveredAt} className="text-muted-foreground" />,
                  },
                ]}
              />
            }
          />
        ))}
      {managing && (
        <DestinationDialog
          org={org}
          destination={editing === "new" ? undefined : editing}
          open={editing !== undefined}
          onOpenChange={(open) => !open && setEditing(undefined)}
        />
      )}
    </>
  );
}

type Draft = {
  name: string;
  kind: Config["kind"];
  secret: string;
  endpoint: string;
  region: string;
  bucket: string;
  prefix: string;
  pathStyle: boolean;
  accessKeyId: string;
  url: string;
  index: string;
  site: string;
  service: string;
};

function draftOf(destination?: Destination): Draft {
  const config = destination?.config;
  return {
    name: destination?.name ?? "",
    kind: config?.kind ?? "s3",
    secret: "",
    endpoint: config?.kind === "s3" ? (config.endpoint ?? "") : "",
    region: config?.kind === "s3" ? config.region : "",
    bucket: config?.kind === "s3" ? config.bucket : "",
    prefix: config?.kind === "s3" ? (config.prefix ?? "") : "",
    pathStyle: config?.kind === "s3" ? (config.pathStyle ?? false) : false,
    accessKeyId: config?.kind === "s3" ? config.accessKeyId : "",
    url: config?.kind === "splunk" || config?.kind === "webhook" || config?.kind === "elastic" ? config.url : "",
    index: config?.kind === "splunk" ? (config.index ?? "") : config?.kind === "elastic" ? config.index : "",
    site: config?.kind === "datadog" ? config.site : "datadoghq.com",
    service: config?.kind === "datadog" ? (config.service ?? "ferricheck") : "ferricheck",
  };
}

function configOf(draft: Draft): Config {
  switch (draft.kind) {
    case "s3":
      return {
        kind: "s3",
        endpoint: draft.endpoint.trim() || null,
        region: draft.region.trim(),
        bucket: draft.bucket.trim(),
        prefix: draft.prefix.trim(),
        pathStyle: draft.pathStyle,
        accessKeyId: draft.accessKeyId.trim(),
      };
    case "splunk":
      return { kind: "splunk", url: draft.url.trim(), index: draft.index.trim() || null };
    case "webhook":
      return { kind: "webhook", url: draft.url.trim() };
    case "datadog":
      return { kind: "datadog", site: draft.site.trim(), service: draft.service.trim() || null };
    case "elastic":
      return { kind: "elastic", url: draft.url.trim(), index: draft.index.trim() };
  }
}

function TextField({
  id,
  label,
  name,
  value,
  onChange,
  placeholder,
  description,
  secret,
  mono,
}: {
  id: string;
  label: string;
  name: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  description?: string;
  secret?: boolean;
  mono?: boolean;
}) {
  return (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <DialogField name={name} description={description}>
        {(error) => (
          <Input
            id={id}
            type={secret ? "password" : "text"}
            className={mono ? "font-mono" : undefined}
            placeholder={placeholder}
            autoComplete="off"
            spellCheck={false}
            aria-invalid={Boolean(error) || undefined}
            value={value}
            onChange={(e) => onChange(e.target.value)}
          />
        )}
      </DialogField>
    </Field>
  );
}

function DestinationDialog({
  org,
  destination,
  open,
  onOpenChange,
}: {
  org: string;
  destination?: Destination;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [draft, setDraft] = useState<Draft>(() => draftOf(destination));
  const [seen, setSeen] = useState(destination?.id);
  if (open && seen !== destination?.id) {
    setSeen(destination?.id);
    setDraft(draftOf(destination));
  }
  const set =
    <K extends keyof Draft>(key: K) =>
    (value: Draft[K]) =>
      setDraft({ ...draft, [key]: value });
  const save = useAction(
    () =>
      destination
        ? unwrap(
            api.PATCH("/api/v1/orgs/{org}/audit-destinations/{id}", {
              params: { path: { org, id: destination.id } },
              body: { name: draft.name, config: configOf(draft), ...(draft.secret ? { secret: draft.secret } : {}) },
            }),
          )
        : unwrap(
            api.POST("/api/v1/orgs/{org}/audit-destinations", {
              params: { path: { org } },
              body: { name: draft.name, config: configOf(draft), secret: draft.secret },
            }),
          ),
    {
      success: (saved) => (destination ? `${saved.name} saved` : `${saved.name} added`),
      invalidates: [[...keys.org(org), "audit-destinations"]],
      inline: true,
    },
  );
  const kindDescription: Record<Config["kind"], string> = {
    s3: "Each hour's entries become one gzipped JSON Lines object under the prefix, by date, written once.",
    splunk: "Entries go in acknowledged batches. Turn on indexer acknowledgement for the token.",
    webhook: "Delivers NDJSON batches signed with HMAC-SHA256 in X-Ferricheck-Signature.",
    datadog: "Streams structured JSON log batches to the Datadog Logs v2 intake for your site.",
    elastic: "Indexes batches via Elasticsearch / OpenSearch _bulk NDJSON with an API key.",
  };
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setSeen(undefined);
      }}
      size="lg"
      title={destination ? `Edit ${destination.name}` : "Add an audit destination"}
      description={kindDescription[draft.kind]}
      submitLabel={destination ? "Save destination" : "Add destination"}
      errorTitle={destination ? "Destination not saved" : "Destination not added"}
      submitDisabled={!draft.name.trim() || (!destination && !draft.secret)}
      onSubmit={() => save.mutateAsync(undefined)}
    >
      <TextField
        id="destination-name"
        label="Name"
        name="name"
        value={draft.name}
        onChange={set("name")}
        placeholder="Archive"
      />
      {!destination && (
        <Field>
          <FieldLabel>Kind</FieldLabel>
          <SegmentedControl
            label="Kind"
            value={draft.kind}
            onChange={set("kind")}
            items={[
              { value: "s3", label: "S3" },
              { value: "splunk", label: "Splunk" },
              { value: "datadog", label: "Datadog" },
              { value: "elastic", label: "Elastic" },
              { value: "webhook", label: "Webhook" },
            ]}
          />
        </Field>
      )}
      {draft.kind === "s3" ? (
        <>
          <TextField
            id="destination-bucket"
            label="Bucket"
            name="config.bucket"
            value={draft.bucket}
            onChange={set("bucket")}
            placeholder="acme-audit"
            mono
          />
          <TextField
            id="destination-prefix"
            label="Prefix"
            name="config.prefix"
            value={draft.prefix}
            onChange={set("prefix")}
            placeholder="ferricheck/"
            description="Keys are {prefix}{yyyy}/{mm}/{dd}/{HH}/, in UTC."
            mono
          />
          <TextField
            id="destination-region"
            label="Region"
            name="config.region"
            value={draft.region}
            onChange={set("region")}
            placeholder="eu-west-1"
            mono
          />
          <TextField
            id="destination-endpoint"
            label="Endpoint"
            name="config.endpoint"
            value={draft.endpoint}
            onChange={set("endpoint")}
            placeholder="https://s3.example.com"
            description="Leave empty for AWS; name it for any other store answering the S3 API."
            mono
          />
          <Field orientation="horizontal">
            <Switch id="destination-path-style" checked={draft.pathStyle} onCheckedChange={set("pathStyle")} />
            <FieldLabel htmlFor="destination-path-style">Bucket in the path</FieldLabel>
            <FieldDescription>
              For stores addressing the bucket after the host, as most outside AWS do.
            </FieldDescription>
          </Field>
          <TextField
            id="destination-key-id"
            label="Access key ID"
            name="config.accessKeyId"
            value={draft.accessKeyId}
            onChange={set("accessKeyId")}
            mono
          />
          <TextField
            id="destination-secret"
            label="Secret access key"
            name="secret"
            value={draft.secret}
            onChange={set("secret")}
            secret
            description={
              destination
                ? "Leave empty to keep the one it has; give it again to change the endpoint, region, bucket or addressing."
                : "Sealed, and never shown again."
            }
          />
        </>
      ) : draft.kind === "datadog" ? (
        <>
          <TextField
            id="destination-site"
            label="Datadog site"
            name="config.site"
            value={draft.site}
            onChange={set("site")}
            placeholder="datadoghq.com"
            description="e.g. datadoghq.com, datadoghq.eu, us3.datadoghq.com, us5.datadoghq.com, ap1.datadoghq.com."
            mono
          />
          <TextField
            id="destination-service"
            label="Service name"
            name="config.service"
            value={draft.service}
            onChange={set("service")}
            placeholder="ferricheck"
            mono
          />
          <TextField
            id="destination-token"
            label="Datadog API key"
            name="secret"
            value={draft.secret}
            onChange={set("secret")}
            secret
            description={
              destination
                ? "Leave empty to keep the one it has; give it again to change the site."
                : "Sealed, and never shown again."
            }
          />
        </>
      ) : draft.kind === "elastic" ? (
        <>
          <TextField
            id="destination-url"
            label="Elasticsearch / OpenSearch URL"
            name="config.url"
            value={draft.url}
            onChange={set("url")}
            placeholder="https://elastic.example.com:9200"
            mono
          />
          <TextField
            id="destination-index"
            label="Index"
            name="config.index"
            value={draft.index}
            onChange={set("index")}
            placeholder="ferricheck-audit"
            mono
          />
          <TextField
            id="destination-token"
            label="API key"
            name="secret"
            value={draft.secret}
            onChange={set("secret")}
            secret
            description={
              destination
                ? "Leave empty to keep the one it has; give it again to change the URL."
                : "Sealed, and never shown again."
            }
          />
        </>
      ) : draft.kind === "webhook" ? (
        <>
          <TextField
            id="destination-url"
            label="Webhook URL"
            name="config.url"
            value={draft.url}
            onChange={set("url")}
            placeholder="https://siem.example.com/ingest"
            mono
          />
          <TextField
            id="destination-token"
            label="Signing secret"
            name="secret"
            value={draft.secret}
            onChange={set("secret")}
            secret
            description={
              destination
                ? "Leave empty to keep the one it has; give it again to change the URL."
                : "Used to compute X-Ferricheck-Signature (HMAC-SHA256). Sealed and never shown again."
            }
          />
        </>
      ) : (
        <>
          <TextField
            id="destination-url"
            label="Collector URL"
            name="config.url"
            value={draft.url}
            onChange={set("url")}
            placeholder="https://splunk.example.com:8088"
            mono
          />
          <TextField
            id="destination-index"
            label="Index"
            name="config.index"
            value={draft.index}
            onChange={set("index")}
            placeholder="The token's default"
            mono
          />
          <TextField
            id="destination-token"
            label="HEC token"
            name="secret"
            value={draft.secret}
            onChange={set("secret")}
            secret
            description={
              destination
                ? "Leave empty to keep the one it has; give it again to change the collector URL."
                : "Sealed, and never shown again."
            }
          />
        </>
      )}
    </FormDialog>
  );
}
