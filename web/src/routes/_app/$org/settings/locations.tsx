import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Plus, Server, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationsQuery, runnersQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { Page, PageHeader } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { StatusDot } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Input } from "#/components/ui/input";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/locations")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationsQuery(params.org)),
  head: () => ({ meta: [{ title: "Locations · ferricheck" }] }),
  component: Locations,
});

function Runners({ org, location }: { org: string; location: Location }) {
  const runners = useQuery(runnersQuery(org, location.id));
  const [name, setName] = useState("");
  const [token, setToken] = useState<string>();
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
  const origin = typeof window === "undefined" ? "https://ferricheck.example.com" : window.location.origin;
  return (
    <div className="flex flex-col gap-3">
      {token && (
        <SecretReveal
          title="Runner token"
          value={token}
          hint="Start the runner inside the network it should watch. The token is shown once."
        />
      )}
      {token && (
        <pre className="overflow-x-auto rounded-md bg-muted p-3 font-mono text-xs">
          {`FERRICHECK_URL=${origin} \\
FERRICHECK_RUNNER_TOKEN=${token} \\
FERRICHECK_ALLOW_PRIVATE_TARGETS=true \\
ferricheck runner`}
        </pre>
      )}
      <ul className="flex flex-col divide-y text-sm">
        {(runners.data ?? []).map((runner) => (
          <li key={runner.id} className="flex items-center gap-3 py-2">
            <StatusDot status={runner.online ? "passing" : "paused"} />
            <Server className="size-4 text-muted-foreground" />
            <span className="flex-1 font-medium">{runner.name}</span>
            <span className="text-muted-foreground">{runner.version ? `v${runner.version}` : "never connected"}</span>
            <span className="w-32 text-right text-muted-foreground">
              {runner.lastSeenAt ? ago(runner.lastSeenAt) : ""}
            </span>
            <Confirm
              title={`Revoke ${runner.name}?`}
              description="It stops taking work at once."
              action="Revoke"
              onConfirm={() => revoke.mutate(runner.id)}
            >
              <Button variant="ghost" size="icon-sm" aria-label="Revoke">
                <Trash2 />
              </Button>
            </Confirm>
          </li>
        ))}
      </ul>
      <form
        method="post"
        className="flex gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          create.mutate(undefined);
        }}
      >
        <Input placeholder="Runner name, e.g. office-1" value={name} onChange={(e) => setName(e.target.value)} />
        <Button type="submit" variant="secondary" disabled={create.isPending}>
          <Plus /> Add runner
        </Button>
      </form>
    </div>
  );
}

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
    <Page className="max-w-4xl">
      <PageHeader
        title="Locations"
        description="Where checks run from. Private locations are runners you host, so checks can reach internal services; they only call out to ferricheck."
      />
      <div className="flex flex-col gap-6">
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Shared locations</CardTitle>
          </CardHeader>
          <CardContent className="flex flex-col divide-y text-sm">
            {shared.length === 0 && <p className="py-4 text-muted-foreground">None configured on this server.</p>}
            {shared.map((location) => (
              <div key={location.id} className="flex items-center gap-3 py-2">
                <StatusDot status={location.runnersOnline > 0 ? "passing" : "failing"} />
                <span className="flex-1 font-medium">{location.name}</span>
                <span className="text-muted-foreground">{location.region}</span>
                <Badge variant="outline">{location.runnersOnline} runners online</Badge>
              </div>
            ))}
          </CardContent>
        </Card>
        {own.map((location) => (
          <Card key={location.id}>
            <CardHeader className="flex flex-row items-start justify-between">
              <div>
                <CardTitle className="flex items-center gap-2 text-base">
                  <StatusDot status={location.runnersOnline > 0 ? "passing" : "failing"} />
                  {location.name}
                </CardTitle>
                <CardDescription>
                  {location.runnersOnline} online · {location.queued} jobs waiting{" "}
                  {location.region && `· ${location.region}`}
                </CardDescription>
              </div>
              <Confirm
                title={`Delete ${location.name}?`}
                description="Checks stop running here; checks with no other location stop running at all."
                onConfirm={() => remove.mutate(location.id)}
              >
                <Button variant="ghost" size="icon-sm" aria-label="Delete location">
                  <Trash2 />
                </Button>
              </Confirm>
            </CardHeader>
            <CardContent>
              <Runners org={org} location={location} />
            </CardContent>
          </Card>
        ))}
        <Card>
          <CardHeader>
            <CardTitle className="text-base">New private location</CardTitle>
          </CardHeader>
          <CardContent>
            <form
              method="post"
              className="flex flex-wrap gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (name.trim()) create.mutate(undefined);
              }}
            >
              <Input
                placeholder="Office network"
                value={name}
                onChange={(e) => setName(e.target.value)}
                className="min-w-48 flex-1"
              />
              <Input
                placeholder="Region (optional)"
                value={region}
                onChange={(e) => setRegion(e.target.value)}
                className="w-48"
              />
              <Button type="submit" disabled={!name.trim() || create.isPending}>
                <Plus /> Create
              </Button>
            </form>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
