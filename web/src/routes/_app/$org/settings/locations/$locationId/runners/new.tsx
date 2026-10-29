import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationInstallQuery, locationQuery, orgQuery, runnerQuery } from "#/api/queries";
import type { Location, Runner } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { InstallTabs, installCommands, plural } from "#/components/app/locations";
import type { InstallOptions } from "#/components/app/locations";
import { PageHeader } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusDot } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/runners/new")({
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(locationInstallQuery(params.org, params.locationId)),
  staticData: { crumb: "Add a runner" },
  head: () => ({ meta: [{ title: "Add a runner · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: AddRunner,
});

const BROWSERS: Record<string, string> = { chromium: "Chromium", firefox: "Firefox", webkit: "WebKit" };

/** A name no runner here is likely to have yet: the location's ID and the next number. */
function nextName(location: Location): string {
  return `${location.slug}-${location.runnersTotal + 1}`;
}

function Connection({ runner, onAnother, org }: { runner: Runner; onAnother: () => void; org: string }) {
  const connected = runner.status !== "never_connected";
  const caps = runner.capabilities;
  return (
    <SettingsCard
      id="connection"
      title="Connection"
      description="This turns as soon as the runner calls in; there is nothing to refresh."
      actions={
        connected && (
          <>
            <Button variant="outline" size="sm" onClick={onAnother}>
              Add another
            </Button>
            <Button asChild size="sm">
              <Link
                to="/$org/settings/locations/$locationId/runners/$runnerId"
                params={{ org, locationId: runner.locationId, runnerId: runner.id }}
              >
                View runner
              </Link>
            </Button>
          </>
        )
      }
    >
      {connected ? (
        <div role="status" className="flex flex-col gap-1.5">
          <span className="flex items-center gap-2.5 font-medium">
            <StatusDot status="online" />
            {runner.name} connected
          </span>
          <span className="pl-[18px] text-muted-foreground">
            {[
              runner.version && `ferricheck ${runner.version}`,
              caps && `${caps.os} ${caps.arch}`,
              runner.browsers.length > 0
                ? runner.browsers.map((b) => `${BROWSERS[b.name] ?? b.name} ${b.version}`).join(", ")
                : caps && !caps.browsersProbed
                  ? "looking for browsers"
                  : "no browser found",
              `${plural(runner.slots, "job slot")}`,
              caps && plural(caps.slots.browser.total, "browser slot"),
              caps?.isolation === "sandbox" && "sandboxed",
            ]
              .filter(Boolean)
              .join(" · ")}
          </span>
        </div>
      ) : (
        <div role="status" className="flex flex-col gap-3">
          <div className="flex flex-col gap-1.5">
            <span className="flex items-center gap-2.5 font-medium">
              <StatusDot status="never_connected" />
              Waiting for {runner.name} to connect…
            </span>
            <span className="pl-[18px] text-muted-foreground">
              Start it with one of the commands above. It shows here as soon as it calls in.
            </span>
          </div>
          <Collapsible className="pl-[18px]">
            <CollapsibleTrigger className="group inline-flex items-center gap-1 rounded-sm font-medium text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
              <ChevronRight className="size-4 transition-transform group-data-[state=open]:rotate-90" />
              It does not connect
            </CollapsibleTrigger>
            <CollapsibleContent>
              <ul className="mt-2 flex max-w-[72ch] list-disc flex-col gap-1.5 pl-5 type-prose text-muted-foreground">
                <li>
                  <span className="text-foreground">Rejected the runner token:</span> the token was mistyped or the
                  runner was revoked. Revoke it and add another.
                </li>
                <li>
                  <span className="text-foreground">Cannot reach the server:</span> the runner needs outbound HTTPS to
                  the address in <code className="font-mono type-meta">FERRICHECK_URL</code>, through a proxy with{" "}
                  <code className="font-mono type-meta">HTTPS_PROXY</code> if the network has one.
                </li>
                <li>
                  <span className="text-foreground">Certificate errors</span> behind a proxy that inspects TLS: give the
                  runner your company&apos;s CA with <code className="font-mono type-meta">FERRICHECK_CA_FILE</code>.
                </li>
              </ul>
            </CollapsibleContent>
          </Collapsible>
        </div>
      )}
    </SettingsCard>
  );
}

function AddRunner() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: install } = useSuspenseQuery(locationInstallQuery(org, locationId));
  useSuspenseQuery(orgQuery(org));
  const [name, setName] = useState(() => nextName(location));
  const [created, setCreated] = useState<{ id: string; name: string; token: string }>();
  const [options, setOptions] = useState<InstallOptions>({
    concurrency: 16,
    browsers: 2,
    labels: "",
    privateTargets: true,
    sandboxRuntime: "docker",
    sandboxImage: install.sandboxImage ?? "",
  });
  const update = (patch: Partial<InstallOptions>) => setOptions((current) => ({ ...current, ...patch }));
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const runner = useQuery({
    ...runnerQuery(org, locationId, created?.id ?? ""),
    enabled: Boolean(created),
    // Events turn the card at once; polling covers a stream that dropped.
    refetchInterval: (query) => (query.state.data?.status === "never_connected" ? 5000 : false),
  });
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations/{id}/runners", {
          params: { path: { org, id: locationId } },
          body: { name: name.trim() },
        }),
      ),
    {
      success: (made) => `Token for ${made.runner.name} created`,
      invalidates: [[...keys.org(org), "locations"]],
      onSuccess: (made) => setCreated({ id: made.runner.id, name: made.runner.name, token: made.token }),
      inline: true,
    },
  );
  const labelsValid = options.labels
    .split(",")
    .map((label) => label.trim())
    .filter(Boolean)
    .every((label) => /^[a-z0-9][a-z0-9:._/-]*$/.test(label));
  const commands = installCommands(
    {
      origin,
      token: created?.token ?? "<token>",
      runner: created?.name ?? (name.trim() || "runner"),
      image: install.image ?? `registry.example.com/ferricheck:${install.version}`,
      sandboxed: location.isolation === "sandbox",
    },
    options,
  );
  return (
    <>
      <PageHeader
        title="Add a runner"
        description={`Runners for ${location.name} connect out to ferricheck over HTTPS, so nothing needs to be opened inbound. Start as many as you need; each takes its share of the work.`}
      />

      <SettingsCard
        id="token"
        title="Name and token"
        description={
          created
            ? "Copy the token now; it is not shown again. The commands below already carry it."
            : "Each runner has a token of its own, so one can be revoked without stopping the others."
        }
        actions={
          !created && (
            <Button
              size="sm"
              disabled={!name.trim() || create.isPending}
              aria-busy={create.isPending || undefined}
              onClick={() => create.mutate(undefined)}
            >
              {create.isPending && <Spinner />}
              Create token
            </Button>
          )
        }
        error={create.error}
        errorTitle="Token not created"
        hint={
          created ? `${created.name} is listed under Runners from now on.` : "The name is how it reads on every page."
        }
      >
        {created ? (
          <SecretReveal
            title={`Token for ${created.name}`}
            value={created.token}
            hint="Store it as a secret wherever the runner starts."
          />
        ) : (
          <Field className="sm:max-w-sm">
            <FieldLabel htmlFor="runner-name">Name</FieldLabel>
            <Input
              id="runner-name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && name.trim() && !create.isPending) create.mutate(undefined);
              }}
              autoComplete="off"
              spellCheck={false}
            />
          </Field>
        )}
      </SettingsCard>

      <SettingsCard
        id="options"
        title="Options"
        description="How much this runner takes on and what it may reach. They change the commands below; nothing is saved."
      >
        <div className="grid gap-5 sm:grid-cols-2">
          <Field>
            <FieldLabel htmlFor="runner-concurrency">Jobs at once</FieldLabel>
            <Input
              id="runner-concurrency"
              type="number"
              min={1}
              max={256}
              value={options.concurrency}
              onChange={(e) => update({ concurrency: Math.max(1, Number(e.target.value) || 1) })}
            />
            <FieldDescription>HTTP, TCP and DNS checks are light; 16 suits most machines.</FieldDescription>
          </Field>
          <Field>
            <FieldLabel htmlFor="runner-browsers">Browsers at once</FieldLabel>
            <Input
              id="runner-browsers"
              type="number"
              min={0}
              max={64}
              value={options.browsers}
              onChange={(e) => update({ browsers: Math.max(0, Number(e.target.value) || 0) })}
            />
            <FieldDescription>Each browser check needs about 1 GB of memory while it runs.</FieldDescription>
          </Field>
        </div>
        <Field data-invalid={labelsValid ? undefined : true}>
          <FieldLabel htmlFor="runner-labels">Labels</FieldLabel>
          <Input
            id="runner-labels"
            placeholder="gpu, region:eu"
            value={options.labels}
            onChange={(e) => update({ labels: e.target.value })}
            autoComplete="off"
            spellCheck={false}
            className="font-mono sm:max-w-sm"
            aria-invalid={!labelsValid}
          />
          {labelsValid ? (
            <FieldDescription>
              Optional, separated by commas. Work that asks for labels goes only to runners carrying all of them.
            </FieldDescription>
          ) : (
            <FieldError>Lowercase letters, digits and : . _ - /, starting with a letter or digit.</FieldError>
          )}
        </Field>
        <Field orientation="horizontal" className="justify-between">
          <div className="flex flex-col gap-1">
            <FieldLabel htmlFor="runner-private">Let checks reach private addresses</FieldLabel>
            <FieldDescription>
              On for a location inside your network, whose checks watch services only it can reach.
            </FieldDescription>
          </div>
          <Switch
            id="runner-private"
            checked={options.privateTargets}
            onCheckedChange={(privateTargets) => update({ privateTargets })}
          />
        </Field>
        {location.isolation === "sandbox" && (
          <div className="grid gap-5 sm:grid-cols-[12rem_1fr]">
            <Field>
              <FieldLabel htmlFor="runner-runtime">Sandbox runtime</FieldLabel>
              <Select
                value={options.sandboxRuntime}
                onValueChange={(value) => update({ sandboxRuntime: value as InstallOptions["sandboxRuntime"] })}
              >
                <SelectTrigger id="runner-runtime" className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="docker">Docker</SelectItem>
                  <SelectItem value="podman">Podman</SelectItem>
                </SelectContent>
              </Select>
              <FieldDescription>Sandboxes are required here.</FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="runner-image">Job image</FieldLabel>
              <Input
                id="runner-image"
                placeholder="registry.example.com/ferricheck-job@sha256:…"
                value={options.sandboxImage}
                onChange={(e) => update({ sandboxImage: e.target.value })}
                autoComplete="off"
                spellCheck={false}
                className="font-mono"
              />
              <FieldDescription>Pinned by digest; every job starts a fresh container of it.</FieldDescription>
            </Field>
          </div>
        )}
      </SettingsCard>

      <SettingsCard
        id="install"
        title="Install"
        description={
          created
            ? "Start the runner on a machine inside the network it should watch."
            : "Start the runner on a machine inside the network it should watch. The token fills in once you create it."
        }
        hint={
          install.image ? undefined : (
            <>
              Set <code className="font-mono type-meta">FERRICHECK_RUNNER_IMAGE</code> on this server to show your
              registry&apos;s image here.
            </>
          )
        }
      >
        <InstallTabs commands={commands} />
      </SettingsCard>

      {created &&
        (runner.data ? (
          <Connection
            org={org}
            runner={runner.data}
            onAnother={() => {
              setCreated(undefined);
              setName(nextName(location));
              create.reset();
              window.scrollTo(0, 0);
            }}
          />
        ) : (
          <SettingsCard id="connection" title="Connection">
            <EmptyState variant="inline" className="px-0 py-0" title="Looking for the runner…" />
          </SettingsCard>
        ))}
    </>
  );
}
