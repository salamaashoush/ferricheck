import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useCallback, useEffect, useState } from "react";
import { api, unwrap } from "#/api/client";
import { keys, locationInstallQuery, locationKeysQuery, locationQuery, orgQuery, runnersQuery } from "#/api/queries";
import type { Location, LocationKey, Runner } from "#/api/queries";
import { Disclosure } from "#/components/app/disclosure";
import { InstallTabs, installCommands, keyExpired, keySuffix, plural } from "#/components/app/locations";
import type { InstallOptions } from "#/components/app/locations";
import { Page, PageHeader } from "#/components/app/page";
import { RadioCards } from "#/components/app/radio-cards";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusDot } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Switch } from "#/components/ui/switch";
import { ago, day } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/locations/$locationId/runners/new")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(locationInstallQuery(params.org, params.locationId)),
      context.queryClient.ensureQueryData(locationKeysQuery(params.org, params.locationId)),
    ]),
  staticData: { crumb: "Add a runner" },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: AddRunner,
});

const BROWSERS: Record<string, string> = {
  chromium: "Chromium",
  firefox: "Firefox",
  webkit: "WebKit",
  lightpanda: "Lightpanda",
};

/** A key name no key here has yet: `default` first, then the location's ID and a number. */
function nextKeyName(location: Location, existing: LocationKey[]): string {
  const taken = new Set(existing.map((key) => key.name));
  if (!taken.has("default")) return "default";
  let n = existing.length + 1;
  while (taken.has(`${location.slug}-${n}`)) n += 1;
  return `${location.slug}-${n}`;
}

function keyLabel(key: LocationKey): string {
  return [
    key.name,
    keySuffix(key),
    key.lastUsedAt ? `last used ${ago(key.lastUsedAt)}` : "never used",
    key.expiresAt && (keyExpired(key) ? "expired" : `expires ${day(key.expiresAt)}`),
  ]
    .filter(Boolean)
    .join(" · ");
}

/**
 * The runner that joined with `key` since the page started watching: one
 * not listed then, or one that has connected again since.
 */
function joinedSince(runners: Runner[] | undefined, key: string, before: Map<string, string | null>) {
  return runners?.find(
    (runner) =>
      runner.keyId === key &&
      runner.online &&
      (!before.has(runner.id) || before.get(runner.id) !== (runner.connectedAt ?? null)),
  );
}

function Troubleshooting() {
  return (
    <Disclosure label="It does not connect" className="pl-[18px]">
      <ul className="flex max-w-[72ch] list-disc flex-col gap-1.5 pl-5 type-prose text-muted-foreground">
        <li>
          <span className="text-foreground">Does not know this location key:</span> the key was mistyped. Check the
          secret it reads, or create another key.
        </li>
        <li>
          <span className="text-foreground">The location key was revoked</span> or has expired: create another key and
          start the runner with it.
        </li>
        <li>
          <span className="text-foreground">Cannot reach the server:</span> the runner needs outbound HTTPS to the
          address in <code className="font-mono type-meta">FERRICHECK_URL</code>, through a proxy with{" "}
          <code className="font-mono type-meta">HTTPS_PROXY</code> if the network has one.
        </li>
        <li>
          <span className="text-foreground">Certificate errors</span> behind a proxy that inspects TLS: give the runner
          your company&apos;s CA with <code className="font-mono type-meta">FERRICHECK_CA_FILE</code>.
        </li>
      </ul>
    </Disclosure>
  );
}

function BareMetalWaylandDisclosure() {
  return (
    <Disclosure label="Optional: enable native Wayland live sessions on Linux (wlandr)">
      <div className="flex max-w-[72ch] flex-col gap-2 pl-[18px] type-prose text-muted-foreground">
        <p>
          Official Docker and Kubernetes runner images already bundle{" "}
          <code className="font-mono type-meta">wlandr</code> with no extra container privileges. On a bare-metal Linux
          host, install the static <code className="font-mono type-meta">wlandr</code> binary on{" "}
          <code className="font-mono type-meta">PATH</code> (such as{" "}
          <code className="font-mono type-meta">/usr/local/bin/wlandr</code>) or point the runner at it with{" "}
          <code className="font-mono type-meta">--wlandr</code> or{" "}
          <code className="font-mono type-meta">FERRICHECK_WLANDR</code>:
        </p>
        <ul className="flex list-disc flex-col gap-1.5 pl-5">
          <li>
            On startup, the runner runs <code className="font-mono type-meta">wlandr --version</code> and advertises
            Wayland (<code className="font-mono type-meta">wland</code>) support when{" "}
            <code className="font-mono type-meta">profile:session</code> and{" "}
            <code className="font-mono type-meta">http</code> are present.
          </li>
          <li>
            No display server, GPU, or elevated privileges are required;{" "}
            <code className="font-mono type-meta">wlandr</code> runs headless as the runner&apos;s user.
          </li>
          <li>
            macOS and Windows runners, as well as Linux hosts without{" "}
            <code className="font-mono type-meta">wlandr</code>, automatically fall back to browser Screencast.
          </li>
        </ul>
      </div>
    </Disclosure>
  );
}

function Connection({
  org,
  locationId,
  runner,
  onAnother,
}: {
  org: string;
  locationId: string;
  runner?: Runner;
  onAnother: () => void;
}) {
  const caps = runner?.capabilities;
  const wlandrVersion = caps?.wlandr?.trim();
  return (
    <SettingsCard
      id="connection"
      title="Connection"
      description="This turns as soon as a runner joins with the key; there is nothing to refresh."
      actions={
        runner && (
          <>
            <Button variant="outline" size="sm" onClick={onAnother}>
              Add another
            </Button>
            <Button asChild size="sm">
              <Link
                to="/$org/locations/$locationId/runners/$runnerId"
                params={{ org, locationId, runnerId: runner.id }}
              >
                View runner
              </Link>
            </Button>
          </>
        )
      }
    >
      {runner ? (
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
              wlandrVersion && `Wayland (wland) ${wlandrVersion}`,
              plural(runner.slots, "job slot"),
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
              Waiting for a runner to connect…
            </span>
            <span className="pl-[18px] text-muted-foreground">
              Start one with a command above. It shows here as soon as it joins.
            </span>
          </div>
          <Troubleshooting />
        </div>
      )}
    </SettingsCard>
  );
}

function AddRunner() {
  const { org, locationId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: install } = useSuspenseQuery(locationInstallQuery(org, locationId));
  const { data: existing } = useSuspenseQuery(locationKeysQuery(org, locationId));
  useSuspenseQuery(orgQuery(org));
  const [mode, setMode] = useState<"create" | "existing">(existing.length > 0 ? "existing" : "create");
  const [keyName, setKeyName] = useState(() => nextKeyName(location, existing));
  const [created, setCreated] = useState<{ id: string; name: string; token: string }>();
  const [chosen, setChosen] = useState<string>(existing[0]?.id ?? "");
  // The runners listed when the page began watching for one to join.
  const [before, setBefore] = useState<Map<string, string | null>>();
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

  const watched = mode === "create" ? created?.id : chosen || undefined;
  const watch = useCallback(async () => {
    const listed = await queryClient.fetchQuery({ ...runnersQuery(org, locationId), staleTime: 0 });
    setBefore(new Map(listed.map((runner) => [runner.id, runner.connectedAt ?? null])));
  }, [queryClient, org, locationId]);
  // Watching starts over whenever the key changes.
  useEffect(() => {
    if (watched) void watch();
    else setBefore(undefined);
  }, [watched, watch]);
  const runners = useQuery({
    ...runnersQuery(org, locationId),
    enabled: Boolean(watched && before),
    // Events turn the card at once; polling covers a stream that dropped.
    refetchInterval: (query) => (watched && before && !joinedSince(query.state.data, watched, before) ? 5000 : false),
  });
  const joined = watched && before ? joinedSince(runners.data, watched, before) : undefined;

  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations/{id}/keys", {
          params: { path: { org, id: locationId } },
          body: { name: keyName.trim() },
        }),
      ),
    {
      success: (made) => `Key ${made.key.name} created`,
      invalidates: [[...keys.org(org), "locations"]],
      onSuccess: (made) => setCreated({ id: made.key.id, name: made.key.name, token: made.token }),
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
      key: mode === "create" ? created?.token : undefined,
      slug: location.slug,
      image: install.image ?? `ghcr.io/salamaashoush/ferricheck-runner:${install.version}`,
      sandboxed: location.isolation === "sandbox",
    },
    options,
  );
  const chosenKey = existing.find((key) => key.id === chosen);
  return (
    <Page>
      <PageHeader
        title="Add a runner"
        description={`Runners for ${location.name} connect out to ferricheck over HTTPS, so nothing needs to be opened inbound. Start as many as you need with one key; each joins as a runner of its own.`}
      />
      <>
        <SettingsCard
          id="key"
          title="Key"
          description="Runners join this location with a key. Make one per deployment, so one can be revoked without stopping the others."
          actions={
            mode === "create" &&
            !created && (
              <Button
                size="sm"
                disabled={!keyName.trim() || create.isPending}
                aria-busy={create.isPending || undefined}
                onClick={() => create.mutate(undefined)}
              >
                {create.isPending && <Spinner />}
                Create key
              </Button>
            )
          }
          error={create.error}
          errorTitle="Key not created"
          hint={
            mode === "create" ? (
              created ? (
                `${created.name} is listed with the location's keys from now on.`
              ) : (
                "The commands below carry the key once it is made."
              )
            ) : (
              <>
                The commands read the key from <code className="font-mono type-meta">FERRICHECK_LOCATION_KEY</code>{" "}
                where they run.
              </>
            )
          }
        >
          {existing.length > 0 && !created && (
            <RadioCards
              legend="Key"
              hideLegend
              name="key-mode"
              columns={2}
              value={mode}
              onValueChange={setMode}
              options={[
                {
                  value: "existing",
                  title: "Use a key you already have",
                  description: "For more runners in a deployment that has one.",
                },
                { value: "create", title: "Create a key", description: "Shown once, then filled into the commands." },
              ]}
            />
          )}
          {mode === "create" ? (
            created ? (
              <SecretReveal
                title={`Key ${created.name}`}
                value={created.token}
                hint="Copy it now; it is not shown again. Store it as a secret wherever runners start."
              />
            ) : (
              <Field className="sm:max-w-sm">
                <FieldLabel htmlFor="key-name">Name</FieldLabel>
                <Input
                  id="key-name"
                  value={keyName}
                  onChange={(e) => setKeyName(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && keyName.trim() && !create.isPending) create.mutate(undefined);
                  }}
                  autoComplete="off"
                  spellCheck={false}
                />
                <FieldDescription>After the deployment that uses it, such as k8s-prod.</FieldDescription>
              </Field>
            )
          ) : (
            <Field className="sm:max-w-md">
              <FieldLabel htmlFor="key-existing">Key</FieldLabel>
              <Select value={chosen} onValueChange={setChosen}>
                <SelectTrigger id="key-existing" className="w-full">
                  <SelectValue placeholder="Pick a key" />
                </SelectTrigger>
                <SelectContent>
                  {existing.map((key) => (
                    <SelectItem key={key.id} value={key.id}>
                      {keyLabel(key)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>
                {chosenKey && chosenKey.runners > 0
                  ? `${plural(chosenKey.runners, "runner")} joined with it so far.`
                  : "A key is shown only when it is made."}
              </FieldDescription>
            </Field>
          )}
        </SettingsCard>

        <SettingsCard
          id="options"
          title="Options"
          description="How much each runner takes on and what it may reach. They change the commands below; nothing is saved."
          collapsible
          defaultOpen={false}
          summary={[
            `${options.concurrency} concurrent`,
            plural(options.browsers, "browser"),
            options.labels.trim() || "No labels",
          ]}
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
                Optional, separated by commas, besides the key&apos;s own. Work that asks for labels goes only to
                runners carrying all of them.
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
            mode === "create" && !created
              ? "Start runners on machines inside the network they should watch. The key fills in once you create it."
              : "Start runners on machines inside the network they should watch. Each keeps its identity in its work directory, so a restart is the same runner."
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
          <InstallTabs
            commands={commands}
            extras={{
              systemd: <BareMetalWaylandDisclosure />,
              binary: <BareMetalWaylandDisclosure />,
            }}
          />
        </SettingsCard>

        {watched && <Connection org={org} locationId={locationId} runner={joined} onAnother={() => void watch()} />}
      </>
    </Page>
  );
}
