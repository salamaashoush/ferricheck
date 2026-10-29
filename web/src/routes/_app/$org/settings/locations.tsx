import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { MapPin, Plus, Server, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationsQuery, runnersQuery, secretsQuery } from "#/api/queries";
import type { Location, Runner } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { ConfirmDialog, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { TlsFields } from "#/components/app/tls-fields";
import type { TlsValues } from "#/components/app/tls-fields";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/locations")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationsQuery(params.org)),
  staticData: { crumb: "Locations" },
  head: () => ({ meta: [{ title: "Locations · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Locations,
});

const BROWSERS: Record<string, string> = { chromium: "Chromium", firefox: "Firefox", webkit: "WebKit" };

/** Healthy with a runner online, failing once reported offline, otherwise waiting for its first runner. */
function locationStatus(location: Location): string {
  if (location.runnersOnline > 0) return "online";
  return location.offlineSince ? "failing" : "offline";
}

function load(busy: number, total: number): string {
  return total > 0 ? `${busy} of ${total}` : "None";
}

/** The browsers a runner launches, versions on hover, or why it has none to show. */
function RunnerBrowsers({ runner }: { runner: Runner }) {
  const probing = runner.capabilities && !runner.capabilities.browsersProbed;
  if (runner.browsers.length === 0) {
    const reason = probing ? "Checking…" : runner.ferridriverVersion ? "None found" : "No ferridriver";
    return <span className="type-meta text-faint">{reason}</span>;
  }
  const builds = runner.browsers.map((b) => `${BROWSERS[b.name] ?? b.name} ${b.version}`);
  if (runner.ferridriverVersion) builds.push(`ferridriver ${runner.ferridriverVersion}`);
  const slots = runner.online ? runner.capabilities?.slots.browser : undefined;
  return (
    <span className="flex flex-col" title={builds.join("\n")}>
      <span className="type-meta text-muted-foreground">
        {runner.browsers.map((b) => BROWSERS[b.name] ?? b.name).join(", ")}
        {probing && <span className="text-faint">, checking others…</span>}
      </span>
      {slots && (
        <span className="type-meta tabular-nums text-faint">{load(slots.total - slots.free, slots.total)} running</span>
      )}
    </span>
  );
}

/** The labels its operator gave the runner, which work that asks for them must find. */
function RunnerLabels({ runner }: { runner: Runner }) {
  const labels = runner.capabilities?.labels ?? [];
  if (labels.length === 0) return null;
  const text = labels.join(", ");
  return (
    <span className="truncate font-mono type-meta text-muted-foreground" title={text}>
      {text}
    </span>
  );
}

function RunnerVersion({ runner }: { runner: Runner }) {
  if (!runner.version) return <span className="type-meta text-faint">Never connected</span>;
  const capabilities = runner.capabilities;
  return (
    <span className="flex flex-col">
      <span className="flex items-center gap-2">
        <span className="font-mono type-meta text-muted-foreground">v{runner.version}</span>
        {runner.outdated && <Badge variant="outline">Outdated</Badge>}
      </span>
      {capabilities && (
        <span className="type-meta text-faint">
          {capabilities.os} {capabilities.arch}
          {capabilities.isolation === "sandbox" && ", sandboxed"}
        </span>
      )}
    </span>
  );
}

/** How to start a runner for the location: in a sandbox when the pool requires one. */
function runnerCommand(origin: string, token: string, location: Location): string {
  const sandbox =
    location.isolation === "sandbox"
      ? `FERRICHECK_SANDBOX=docker \\
FERRICHECK_SANDBOX_IMAGE=registry.example.com/ferricheck-job@sha256:... \\
FERRICHECK_RUNNER_WORK_DIR=/var/lib/ferricheck \\
`
      : "";
  return `FERRICHECK_URL=${origin} \\
FERRICHECK_RUNNER_TOKEN=${token} \\
FERRICHECK_ALLOW_PRIVATE_TARGETS=true \\
FERRICHECK_RUNNER_LISTEN=0.0.0.0:9465 \\
${sandbox}ferricheck runner`;
}

function AddRunnerDialog({
  org,
  location,
  open,
  onOpenChange,
}: {
  org: string;
  location: Location;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [token, setToken] = useState<string>();
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations/{id}/runners", {
          params: { path: { org, id: location.id } },
          body: { name: name || "runner" },
        }),
      ),
    {
      invalidates: [[...keys.org(org), "locations"]],
      onSuccess: (created) => setToken(created.token),
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setToken(undefined);
        }
      }}
      size={token ? "lg" : "sm"}
      title={token ? "Start the runner" : `Add a runner to ${location.name}`}
      description={
        token
          ? "Run it inside the network it should watch, with this token."
          : "A runner takes work for this location from ferricheck; it only calls out."
      }
      submitLabel="Add runner"
      errorTitle="Runner not added"
      onSubmit={async () => {
        await create.mutateAsync(undefined);
        return KEEP_OPEN;
      }}
      result={
        token && (
          <div className="flex flex-col gap-3">
            <SecretReveal
              title="Runner token"
              value={token}
              hint="Start the runner inside the network it should watch. The token is shown once."
            />
            <CodeBlock label="Copy command" code={runnerCommand(origin, token, location)} />
          </div>
        )
      }
    >
      <Field>
        <FieldLabel htmlFor={`runner-name-${location.id}`}>Runner name</FieldLabel>
        <Input
          id={`runner-name-${location.id}`}
          placeholder="office-1"
          value={name}
          onChange={(e) => setName(e.target.value)}
          autoComplete="off"
        />
      </Field>
    </FormDialog>
  );
}

function Runners({ org, location }: { org: string; location: Location }) {
  const runners = useQuery(runnersQuery(org, location.id));
  const [adding, setAdding] = useState(false);
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/runners/{id}", { params: { path: { org, id } } })),
    { success: "Runner revoked", invalidates: [[...keys.org(org), "locations"]], inline: true },
  );
  return (
    <>
      <SettingsCard
        title={`Runners in ${location.name}`}
        description="The machines that run this location's checks. Revoke one the moment its token may have leaked."
        headerActions={
          <Button size="sm" variant="outline" onClick={() => setAdding(true)}>
            <Plus /> Add runner
          </Button>
        }
        list={
          <DataTable
            bare
            label={`Runners in ${location.name}`}
            rows={runners.data}
            loading={runners.isPending}
            error={runners.error}
            onRetry={() => void runners.refetch()}
            rowKey={(runner) => runner.id}
            empty={
              <EmptyState
                variant="inline"
                title="No runners yet."
                description="Add one to start running checks here."
              />
            }
            columns={[
              {
                id: "name",
                header: "Runner",
                grow: true,
                cell: (runner) => (
                  <span className="flex min-w-0 items-center gap-2">
                    <Server className="size-4 shrink-0 text-faint" />
                    <span className="flex min-w-0 flex-col">
                      <span className="truncate font-medium">{runner.name}</span>
                      <RunnerLabels runner={runner} />
                    </span>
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
                cell: (runner) => <RunnerVersion runner={runner} />,
              },
              {
                id: "load",
                header: "Running",
                align: "end",
                hideBelow: "md",
                cell: (runner) =>
                  runner.online ? (
                    <span className="tabular-nums">{load(runner.inFlight, runner.slots)}</span>
                  ) : (
                    <span className="text-faint">None</span>
                  ),
              },
              {
                id: "browsers",
                header: "Browsers",
                hideBelow: "lg",
                cell: (runner) => <RunnerBrowsers runner={runner} />,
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
                  <ConfirmDialog
                    title={`Revoke ${runner.name}?`}
                    description="It stops taking work at once."
                    action="Revoke runner"
                    onConfirm={() => revoke.mutateAsync(runner.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Revoke ${runner.name}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                ),
              },
            ]}
          />
        }
      />
      <AddRunnerDialog org={org} location={location} open={adding} onOpenChange={setAdding} />
    </>
  );
}

/** What a location's runners are doing now. */
function Health({ location }: { location: Location }) {
  return (
    <div className="flex flex-col gap-3">
      {location.offlineSince && (
        <InlineAlert
          tone="bad"
          title={
            <>
              No runner online since <Timestamp iso={location.offlineSince} />
            </>
          }
        >
          Checks that run here are not running. Admins were told; they hear again when a runner is back.
        </InlineAlert>
      )}
      {location.outdatedRunners > 0 && (
        <InlineAlert
          tone="warn"
          title={`${location.outdatedRunners} ${location.outdatedRunners === 1 ? "runner is" : "runners are"} older than ferricheck`}
        >
          Upgrade {location.outdatedRunners === 1 ? "it" : "them"} so checks run the same way at every location.
        </InlineAlert>
      )}
      <StatStrip
        items={[
          {
            label: "Runners online",
            value: `${location.runnersOnline} of ${location.runnersTotal}`,
            tone: location.runnersTotal > 0 && location.runnersOnline === 0 ? "bad" : undefined,
          },
          {
            label: "Running",
            value: load(location.inFlight, location.slots),
            sub: location.slots > 0 ? "jobs, of the slots online" : "no runner online",
          },
          { label: "Queued", value: location.queued, sub: "waiting for a runner" },
          {
            label: location.versions.length > 1 ? "Versions" : "Version",
            value: location.versions.length > 0 ? location.versions.map((v) => `v${v}`).join(", ") : "None",
            tone: location.outdatedRunners > 0 ? "warn" : undefined,
            sub: location.lastSeenAt ? (
              <>
                last seen <Timestamp iso={location.lastSeenAt} />
              </>
            ) : (
              "never connected"
            ),
          },
        ]}
      />
    </div>
  );
}

type NetworkDraft = { tls: TlsValues; alerting: boolean; minutes: number };

function networkOf(location: Location): NetworkDraft {
  return {
    tls: {
      caBundle: location.tls.caBundle ?? "",
      clientCert: location.tls.clientCert ?? "",
      clientKey: location.tls.clientKey ?? "",
    },
    alerting: location.offlineAlertMinutes != null,
    minutes: location.offlineAlertMinutes ?? 10,
  };
}

/** A private location's TLS defaults and offline alert. */
function LocationSettings({ org, location }: { org: string; location: Location }) {
  const secrets = useQuery(secretsQuery(org));
  const secretNames = (secrets.data ?? []).filter((s) => !s.projectId).map((s) => s.name);
  const { draft, update, dirty, commit } = useDraft(networkOf(location));
  const save = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/locations/{id}", {
          params: { path: { org, id: location.id } },
          body: {
            tls: {
              caBundle: draft.tls.caBundle.trim() || null,
              clientCert: draft.tls.clientCert.trim() || null,
              clientKey: draft.tls.clientKey.trim() || null,
            },
            offlineAlertMinutes: draft.alerting ? draft.minutes : null,
          },
        }),
      ),
    {
      success: "Location saved",
      invalidates: [[...keys.org(org), "locations"]],
      onSuccess: (updated) => commit(networkOf(updated)),
      inline: true,
    },
  );
  return (
    <SettingsCard
      title={`Network of ${location.name}`}
      description="What checks here use when they set none of their own: a CA your company signs internal services with, and a client certificate for services that ask for one."
      hint="Alerts go to the channels chosen under Observability, or to owners and admins by email."
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Location not saved"
    >
      <TlsFields
        id={`location-${location.id}-tls`}
        value={draft.tls}
        onChange={(tls) => update({ tls })}
        secretNames={secretNames}
      />
      <div className="flex flex-wrap items-end gap-4">
        <Field orientation="horizontal" className="w-auto">
          <Switch
            id={`alert-${location.id}`}
            checked={draft.alerting}
            onCheckedChange={(alerting) => update({ alerting })}
          />
          <FieldLabel htmlFor={`alert-${location.id}`}>Alert when no runner is online for</FieldLabel>
        </Field>
        <Field className="w-28">
          <FieldLabel htmlFor={`minutes-${location.id}`} className="sr-only">
            Minutes
          </FieldLabel>
          <Input
            id={`minutes-${location.id}`}
            type="number"
            min={2}
            max={1440}
            disabled={!draft.alerting}
            value={draft.minutes}
            onChange={(e) => update({ minutes: Number(e.target.value) })}
          />
        </Field>
        <span className="pb-2 text-muted-foreground">minutes</span>
      </div>
    </SettingsCard>
  );
}

/** Whether customer code runs in a fresh sandbox per job here, or as processes on its runners. */
function IsolationSettings({ org, location }: { org: string; location: Location }) {
  const { draft: sandboxed, setDraft: setSandboxed, dirty, commit } = useDraft(location.isolation === "sandbox");
  const save = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/locations/{id}", {
          params: { path: { org, id: location.id } },
          body: { isolation: sandboxed ? "sandbox" : "process" },
        }),
      ),
    {
      success: "Isolation saved",
      invalidates: [[...keys.org(org), "locations"]],
      onSuccess: (updated) => commit(updated.isolation === "sandbox"),
      inline: true,
    },
  );
  return (
    <SettingsCard
      title={`Isolation of ${location.name}`}
      description="Suites, sessions and browser checks run code your team wrote. On runners you trust they run as processes; required sandboxes give each job a fresh container with no network but its proxy."
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Isolation not saved"
    >
      <Field orientation="horizontal" className="justify-between">
        <div className="flex flex-col gap-1">
          <FieldLabel htmlFor={`sandbox-${location.id}`}>Run customer code only in sandboxes</FieldLabel>
          <FieldDescription>
            Runners started without a sandbox then take only HTTP, TCP, DNS, SSL and multistep checks here.
          </FieldDescription>
        </div>
        <Switch id={`sandbox-${location.id}`} checked={sandboxed} onCheckedChange={setSandboxed} />
      </Field>
    </SettingsCard>
  );
}

const SHARED: Column<Location>[] = [
  {
    id: "name",
    header: "Location",
    grow: true,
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
  {
    id: "isolation",
    header: "Isolation",
    hideBelow: "sm",
    cell: (l) =>
      l.isolation === "sandbox" ? (
        <span title="Customer code runs in a fresh sandbox per job">
          <Badge variant="outline">Sandboxed</Badge>
        </span>
      ) : (
        <span className="text-muted-foreground" title="Runs customer code as processes on its runners">
          Processes
        </span>
      ),
  },
  { id: "runners", header: "Runners online", align: "end", cell: (l) => l.runnersOnline },
  {
    id: "load",
    header: "Running",
    align: "end",
    hideBelow: "md",
    cell: (l) => <span className="tabular-nums">{load(l.inFlight, l.slots)}</span>,
  },
  { id: "queued", header: "Queued", align: "end", hideBelow: "sm", cell: (l) => l.queued },
];

function NewLocationDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [region, setRegion] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations", {
          params: { path: { org } },
          body: { name, region },
        }),
      ),
    {
      success: "Location created; add a runner to it",
      invalidates: [[...keys.org(org), "locations"]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setRegion("");
        }
      }}
      title="New private location"
      description="A place inside your own network; you run its runners."
      submitLabel="Create location"
      errorTitle="Location not created"
      submitDisabled={!name.trim()}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel htmlFor="loc-name">Name</FieldLabel>
          <Input
            id="loc-name"
            placeholder="Office network"
            value={name}
            onChange={(e) => setName(e.target.value)}
            autoComplete="off"
          />
        </Field>
        <Field>
          <FieldLabel htmlFor="loc-region">Region</FieldLabel>
          <Input
            id="loc-region"
            placeholder="Optional"
            value={region}
            onChange={(e) => setRegion(e.target.value)}
            autoComplete="off"
          />
        </Field>
      </div>
    </FormDialog>
  );
}

function PrivateLocation({ org, location }: { org: string; location: Location }) {
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/locations/{id}", { params: { path: { org, id } } })),
    {
      success: "Location deleted",
      invalidates: [[...keys.org(org), "locations"], keys.checks(org)],
      inline: true,
    },
  );
  return (
    <>
      <SettingsCard
        id={`location-${location.id}`}
        title={
          <span className="inline-flex items-center gap-2">
            <StatusDot status={locationStatus(location)} />
            {location.name}
          </span>
        }
        description={location.region || "A private location."}
        headerActions={
          <ConfirmDialog
            title={`Delete ${location.name}?`}
            description="Checks stop running here; checks with no other location stop running at all."
            action="Delete location"
            onConfirm={() => remove.mutateAsync(location.id)}
          >
            <Button variant="ghost" size="sm" className="text-destructive-foreground">
              <Trash2 /> Delete
            </Button>
          </ConfirmDialog>
        }
      >
        <Health location={location} />
      </SettingsCard>
      <Runners org={org} location={location} />
      <LocationSettings org={org} location={location} />
      <IsolationSettings org={org} location={location} />
    </>
  );
}

function Locations() {
  const { org } = Route.useParams();
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const [creating, setCreating] = useState(false);
  const shared = locations.filter((l) => !l.private);
  const own = locations.filter((l) => l.private);
  return (
    <>
      <PageHeader
        title="Locations"
        description="Where checks run from. Private locations are runners you host, so checks can reach internal services; they only call out to ferricheck."
      />
      <SettingsCard
        id="shared"
        title="Shared locations"
        description="Run by this server for every organization."
        list={
          <DataTable
            bare
            label="Shared locations"
            rows={shared}
            rowKey={(l) => l.id}
            columns={SHARED}
            empty={<EmptyState variant="inline" title="None configured on this server." />}
          />
        }
      />

      <SettingsCard
        id="private"
        title="Private locations"
        description="A place inside your own network; you run its runners, and checks there reach what that network reaches."
        headerActions={
          <Button size="sm" onClick={() => setCreating(true)}>
            <Plus /> New private location
          </Button>
        }
        list={
          own.length === 0 ? (
            <EmptyState
              icon={MapPin}
              title="No private locations yet"
              description="Create one to run checks against services only your network reaches."
            />
          ) : undefined
        }
        hint={
          own.length > 0
            ? `${own.length} private ${own.length === 1 ? "location" : "locations"}, each with its runners and settings below.`
            : undefined
        }
      />

      {own.map((location) => (
        <PrivateLocation key={location.id} org={org} location={location} />
      ))}

      <NewLocationDialog org={org} open={creating} onOpenChange={setCreating} />
    </>
  );
}
