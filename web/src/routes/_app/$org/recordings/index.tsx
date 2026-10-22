import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CircleDot } from "lucide-react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, locationsQuery, projectsQuery, recordingsQuery, tunnelsQuery } from "#/api/queries";
import { DevicePicker } from "#/components/app/check-form/browser-fields";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Narrow, Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const NO_TUNNEL = "none";

export const Route = createFileRoute("/_app/$org/recordings/")({
  validateSearch: z.object({ project: z.string().optional() }),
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
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const recordings = useQuery(recordingsQuery(org));
  const [error, setError] = useState<string>();
  const online = locations.find((l) => l.runnersOnline > 0) ?? locations[0];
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
      setError(undefined);
      try {
        const recording = await unwrap(
          api.POST("/api/v1/orgs/{org}/recordings", {
            params: { path: { org } },
            body: { ...value, device: value.device || null, tunnelId: value.tunnelId || null },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: keys.recordings(org) });
        await navigate({ to: "/$org/recordings/$recordingId", params: { org, recordingId: recording.id } });
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });
  const locationName = new Map(locations.map((l) => [l.id, l.name]));
  return (
    <Page>
      <PageHeader
        title="Record a check"
        description="Use the site in a browser running at one of your locations. Every click, entry and assertion becomes a step of a browser check."
      />
      <Narrow>
        <form
          method="post"
          onSubmit={(event) => {
            event.preventDefault();
            void form.handleSubmit();
          }}
        >
          <FormSection
            title="New recording"
            description="The browser starts clean, as a scheduled run does, and closes when you stop."
            actions={
              <form.AppForm>
                <form.SubmitButton size="sm">
                  <CircleDot /> Start recording
                </form.SubmitButton>
              </form.AppForm>
            }
          >
            {error && (
              <InlineAlert tone="bad" title="Could not start the recording">
                {error}
              </InlineAlert>
            )}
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
                            {l.runnersOnline === 0 ? `${l.name} (no runner online)` : l.name}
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
          </FormSection>
        </form>
      </Narrow>

      <Section id="recordings" title="Recent recordings">
        <DataTable
          label="Recordings"
          rows={recordings.data?.items}
          loading={recordings.isPending}
          error={recordings.error}
          onRetry={() => void recordings.refetch()}
          rowKey={(recording) => recording.id}
          columns={columns(org, locationName)}
          empty={
            <EmptyState
              icon={CircleDot}
              title="No recordings yet"
              description="Start one above to turn what you do on a page into a browser check."
            />
          }
        />
      </Section>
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

function columns(org: string, locationName: Map<string, string>): Column<Schemas["Recording"]>[] {
  return [
    {
      id: "url",
      header: "Start URL",
      grow: true,
      cell: (recording) => (
        <Link
          to="/$org/recordings/$recordingId"
          params={{ org, recordingId: recording.id }}
          className={`truncate font-mono type-meta ${rowLink}`}
        >
          {recording.url}
        </Link>
      ),
    },
    {
      id: "location",
      header: "Location",
      hideBelow: "md",
      cell: (recording) => (
        <span className="text-muted-foreground">{locationName.get(recording.locationId) ?? "Unknown"}</span>
      ),
    },
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (recording) => <StatusBadge status={recording.status} />,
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
