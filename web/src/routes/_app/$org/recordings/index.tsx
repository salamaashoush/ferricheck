import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { CircleDot } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, locationNamesQuery, locationsQuery, projectsQuery, recordingsQuery, tunnelsQuery } from "#/api/queries";
import { DevicePicker } from "#/components/app/check-form/browser-fields";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormDialog } from "#/components/app/dialog";
import { useAppForm } from "#/components/app/form";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const NO_TUNNEL = "none";

export const Route = createFileRoute("/_app/$org/recordings/")({
  validateSearch: z.object({ project: z.string().optional(), create: z.boolean().optional() }),
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Record a check · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Recordings,
});

function Recordings() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  // Only the projects the caller may make checks in.
  const projects = useSuspenseQuery(projectsQuery(org)).data.filter((p) => p.can.includes("checks.edit"));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const recordings = useInfiniteQuery(recordingsQuery(org));
  const rows = recordings.data?.pages.flatMap((page) => page.items);
  const [creating, setCreating] = useCreateDialog();
  const online = locations.find((l) => l.status === "online") ?? locations[0];
  const form = useAppForm({
    defaultValues: {
      url: "https://",
      projectId: projects.find((p) => p.id === search.project)?.id ?? projects[0]?.id ?? "",
      locationId: online?.id ?? "",
      device: "",
      tunnelId: "",
    },
    validators: {
      onSubmit: z.object({
        url: z.url("Enter the page to start from"),
        projectId: z.string().min(1),
        locationId: z.string().min(1, "Pick a location"),
        device: z.string(),
        tunnelId: z.string(),
      }),
    },
    onSubmit: async ({ value }) => {
      const recording = await unwrap(
        api.POST("/api/v1/orgs/{org}/recordings", {
          params: { path: { org } },
          body: { ...value, device: value.device || null, tunnelId: value.tunnelId || null },
        }),
      );
      await queryClient.invalidateQueries({ queryKey: keys.recordings(org) });
      await navigate({ to: "/$org/recordings/$recordingId", params: { org, recordingId: recording.id } });
    },
  });
  const { data: named } = useQuery(locationNamesQuery(org));
  const locationName = new Map((named ?? locations).map((l) => [l.id, l.name]));
  return (
    <Page>
      <PageHeader
        title="Recordings"
        description="Use the site in a browser running at one of your locations. Every click, entry and assertion becomes a step of a browser check."
        actions={
          <Button onClick={() => setCreating(true)}>
            <CircleDot /> New recording
          </Button>
        }
      />
      <FormDialog
        open={creating}
        onOpenChange={setCreating}
        title="New recording"
        description="The browser starts clean, as a scheduled run does, and closes when you stop."
        submitLabel="Start recording"
        errorTitle="Recording not started"
        form={form}
      >
        <FieldGroup>
          <form.AppField name="url">{(field) => <field.TextField label="Start URL" />}</form.AppField>
          <div className="grid gap-4 sm:grid-cols-2">
            <form.Field name="locationId">
              {(field) => (
                <Field>
                  <FieldLabel>Location</FieldLabel>
                  <Select value={field.state.value} onValueChange={field.handleChange}>
                    <SelectTrigger aria-label="Location">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {locations.map((l) => (
                        <SelectItem key={l.id} value={l.id}>
                          {l.status === "online" ? l.name : `${l.name} (${statusLabel(l.status).toLowerCase()})`}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <FieldDescription>Where the page is opened from, as the check will run.</FieldDescription>
                </Field>
              )}
            </form.Field>
            <form.Field name="device">
              {(field) => (
                <Field>
                  <FieldLabel>Device</FieldLabel>
                  <DevicePicker value={field.state.value} onChange={field.handleChange} />
                  <FieldDescription>Its screen size and user agent.</FieldDescription>
                </Field>
              )}
            </form.Field>
          </div>
          <form.Subscribe selector={(state) => state.values.projectId}>
            {(projectId) => (
              <form.Field name="tunnelId">
                {(field) => (
                  <TunnelField
                    org={org}
                    projectId={projectId}
                    value={field.state.value}
                    onChange={field.handleChange}
                  />
                )}
              </form.Field>
            )}
          </form.Subscribe>
          {projects.length > 1 && (
            <form.Field name="projectId">
              {(field) => (
                <Field>
                  <FieldLabel>Project</FieldLabel>
                  <Select
                    value={field.state.value}
                    onValueChange={(value) => {
                      field.handleChange(value);
                      form.setFieldValue("tunnelId", "");
                    }}
                  >
                    <SelectTrigger aria-label="Project">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {projects.map((p) => (
                        <SelectItem key={p.id} value={p.id}>
                          {p.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </Field>
              )}
            </form.Field>
          )}
        </FieldGroup>
      </FormDialog>
      <DataTable
        label="Recordings"
        rows={rows}
        loading={recordings.isPending}
        error={recordings.error}
        onRetry={() => void recordings.refetch()}
        rowKey={(recording) => recording.id}
        columns={columns(org, locationName)}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!recordings.hasNextPage}
              loading={recordings.isFetchingNextPage}
              onLoad={() => void recordings.fetchNextPage()}
            />
          )
        }
        empty={
          <EmptyState
            icon={CircleDot}
            title="No recordings yet"
            description="Record one to turn what you do on a page into a browser check."
            action={
              <Button size="sm" onClick={() => setCreating(true)}>
                New recording
              </Button>
            }
          />
        }
      />
    </Page>
  );
}

function TunnelField({
  org,
  projectId,
  value,
  onChange,
}: {
  org: string;
  projectId: string;
  value: string;
  onChange: (value: string) => void;
}) {
  const tunnels = useQuery({ ...tunnelsQuery(org, projectId), enabled: Boolean(projectId) }).data?.filter(
    (tunnel) => !tunnel.ephemeral,
  );
  if (!tunnels || tunnels.length === 0) return null;
  return (
    <Field>
      <FieldLabel>Tunnel</FieldLabel>
      <Select value={value || NO_TUNNEL} onValueChange={(picked) => onChange(picked === NO_TUNNEL ? "" : picked)}>
        <SelectTrigger aria-label="Tunnel">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={NO_TUNNEL}>None, straight from the location</SelectItem>
          {tunnels.map((tunnel) => (
            <SelectItem key={tunnel.id} value={tunnel.id}>
              {tunnel.name}
              {!tunnel.connected && " (no agent connected)"}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <FieldDescription>To record a site only one of the project's networks reaches.</FieldDescription>
    </Field>
  );
}

function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

function columns(org: string, locationName: Map<string, string>): Column<Schemas["Recording"]>[] {
  return [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (recording) => <StatusBadge status={recording.status} />,
    },
    {
      id: "site",
      header: "Site",
      grow: true,
      cell: (recording) => (
        <Link
          to="/$org/recordings/$recordingId"
          params={{ org, recordingId: recording.id }}
          className={`block truncate ${rowLink}`}
        >
          {host(recording.url)}
        </Link>
      ),
    },
    {
      id: "url",
      header: "Start URL",
      width: "w-72",
      hideBelow: "lg",
      cell: (recording) => <Truncate className="font-mono type-meta text-muted-foreground">{recording.url}</Truncate>,
    },
    {
      id: "location",
      header: "Location",
      width: "w-40",
      hideBelow: "md",
      cell: (recording) => (
        <span className="text-muted-foreground">{locationName.get(recording.locationId) ?? "Unknown"}</span>
      ),
    },
    {
      id: "started",
      header: "Started",
      align: "end",
      hideBelow: "sm",
      cell: (recording) => <Timestamp iso={recording.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
