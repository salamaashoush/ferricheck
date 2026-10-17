import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { MapPin, Plus, Server, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationsQuery, runnersQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/settings/locations")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationsQuery(params.org)),
  staticData: { crumb: "Locations" },
  head: () => ({ meta: [{ title: "Locations · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Locations,
});

function Runners({ org, location }: { org: string; location: Location }) {
  const runners = useQuery(runnersQuery(org, location.id));
  const [name, setName] = useState("");
  const [token, setToken] = useState<string>();
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const invalidates = [[...keys.org(org), "locations"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations/{id}/runners", {
          params: { path: { org, id: location.id } },
          body: { name: name || "runner" },
        }),
      ),
    {
      invalidates,
      onSuccess: (created) => {
        setToken(created.token);
        setName("");
      },
    },
  );
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/runners/{id}", { params: { path: { org, id } } })),
    { success: "Runner revoked", invalidates },
  );
  return (
    <div className="flex flex-col gap-3">
      {token && (
        <>
          <SecretReveal
            title="Runner token"
            value={token}
            hint="Start the runner inside the network it should watch. The token is shown once."
          />
          <CodeBlock
            label="Copy command"
            code={`FERRICHECK_URL=${origin} \\
FERRICHECK_RUNNER_TOKEN=${token} \\
FERRICHECK_ALLOW_PRIVATE_TARGETS=true \\
ferricheck runner`}
          />
        </>
      )}
      <DataTable
        label={`Runners in ${location.name}`}
        rows={runners.data}
        loading={runners.isPending}
        error={runners.error}
        rowKey={(runner) => runner.id}
        empty={
          <EmptyState variant="inline" title="No runners yet." description="Add one to start running checks here." />
        }
        columns={[
          {
            id: "name",
            header: "Runner",
            className: "max-w-0 w-full",
            cell: (runner) => (
              <span className="flex min-w-0 items-center gap-2">
                <Server className="size-4 shrink-0 text-faint" />
                <span className="truncate font-medium">{runner.name}</span>
              </span>
            ),
          },
          {
            id: "status",
            header: "Status",
            cell: (runner) => <StatusBadge status={runner.online ? "online" : "offline"} />,
          },
          {
            id: "version",
            header: "Version",
            hideBelow: "sm",
            cell: (runner) => (
              <span className="font-mono type-meta text-faint">
                {runner.version ? `v${runner.version}` : "Never connected"}
              </span>
            ),
          },
          {
            id: "seen",
            header: "Last seen",
            align: "end",
            hideBelow: "md",
            cell: (runner) =>
              runner.lastSeenAt ? <Timestamp iso={runner.lastSeenAt} className="text-muted-foreground" /> : "",
          },
          {
            id: "revoke",
            header: <span className="sr-only">Revoke</span>,
            width: "w-10",
            cell: (runner) => (
              <Confirm
                title={`Revoke ${runner.name}?`}
                description="It stops taking work at once."
                action="Revoke runner"
                onConfirm={() => revoke.mutate(runner.id)}
              >
                <Button variant="ghost" size="icon-sm" aria-label={`Revoke ${runner.name}`}>
                  <Trash2 />
                </Button>
              </Confirm>
            ),
          },
        ]}
        footer={
          <form
            method="post"
            className="flex gap-2 border-t bg-sunken px-4 py-2.5"
            onSubmit={(event) => {
              event.preventDefault();
              create.mutate(undefined);
            }}
          >
            <Input
              aria-label="Runner name"
              placeholder="Runner name, e.g. office-1"
              value={name}
              onChange={(e) => setName(e.target.value)}
              className="h-8 bg-card"
            />
            <Button type="submit" variant="outline" size="sm" disabled={create.isPending}>
              <Plus /> Add runner
            </Button>
          </form>
        }
      />
    </div>
  );
}

const SHARED: Column<Location>[] = [
  {
    id: "name",
    header: "Location",
    className: "max-w-0 w-full",
    cell: (l) => (
      <span className="flex min-w-0 items-center gap-2.5">
        <StatusDot status={l.runnersOnline > 0 ? "online" : "failing"} />
        <span className="truncate font-medium">{l.name}</span>
      </span>
    ),
  },
  {
    id: "region",
    header: "Region",
    hideBelow: "sm",
    cell: (l) => <span className="text-muted-foreground">{l.region}</span>,
  },
  { id: "runners", header: "Runners online", align: "end", cell: (l) => l.runnersOnline },
  { id: "queued", header: "Queued", align: "end", hideBelow: "sm", cell: (l) => l.queued },
];

function Locations() {
  const { org } = Route.useParams();
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const [name, setName] = useState("");
  const [region, setRegion] = useState("");
  const invalidates = [[...keys.org(org), "locations"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations", {
          params: { path: { org } },
          body: { name, region },
        }),
      ),
    { success: "Location created; add a runner to it", invalidates, onSuccess: () => setName("") },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/locations/{id}", { params: { path: { org, id } } })),
    {
      success: "Location deleted",
      invalidates: [...invalidates, keys.checks(org)],
    },
  );
  const shared = locations.filter((l) => !l.private);
  const own = locations.filter((l) => l.private);
  return (
    <Narrow>
      <PageHeader
        title="Locations"
        description="Where checks run from. Private locations are runners you host, so checks can reach internal services; they only call out to ferricheck."
      />
      <Section id="shared" title="Shared locations">
        <DataTable
          label="Shared locations"
          rows={shared}
          rowKey={(l) => l.id}
          columns={SHARED}
          empty={<EmptyState variant="inline" title="None configured on this server." />}
        />
      </Section>

      {own.map((location) => (
        <Section
          key={location.id}
          id={`location-${location.id}`}
          title={
            <span className="inline-flex items-center gap-2">
              <StatusDot status={location.runnersOnline > 0 ? "online" : "failing"} />
              {location.name}
            </span>
          }
          description={[`${location.runnersOnline} online`, `${location.queued} jobs waiting`, location.region]
            .filter(Boolean)
            .join(", ")}
          actions={
            <Confirm
              title={`Delete ${location.name}?`}
              description="Checks stop running here; checks with no other location stop running at all."
              action="Delete location"
              onConfirm={() => remove.mutate(location.id)}
            >
              <Button variant="ghost" size="sm" className="text-destructive-foreground">
                <Trash2 /> Delete
              </Button>
            </Confirm>
          }
        >
          <Runners org={org} location={location} />
        </Section>
      ))}

      <form
        method="post"
        className="mt-8"
        onSubmit={(event) => {
          event.preventDefault();
          if (name.trim()) create.mutate(undefined);
        }}
      >
        <FormSection
          title="New private location"
          description="A place inside your own network; you run its runners."
          actions={
            <Button type="submit" size="sm" disabled={!name.trim() || create.isPending}>
              <Plus /> Create location
            </Button>
          }
        >
          {own.length === 0 && (
            <p className="flex items-center gap-2 text-muted-foreground">
              <MapPin className="size-4" /> You have no private locations yet.
            </p>
          )}
          <div className="grid gap-4 sm:grid-cols-2">
            <Field>
              <FieldLabel htmlFor="loc-name">Name</FieldLabel>
              <Input
                id="loc-name"
                placeholder="Office network"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="loc-region">Region</FieldLabel>
              <Input
                id="loc-region"
                placeholder="Optional"
                value={region}
                onChange={(e) => setRegion(e.target.value)}
              />
            </Field>
          </div>
        </FormSection>
      </form>
    </Narrow>
  );
}
