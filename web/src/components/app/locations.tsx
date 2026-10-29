import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { MoreHorizontal, Pause, Pencil, Play, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, locationChecksQuery } from "#/api/queries";
import type { Location, QueueDepth, Runner } from "#/api/queries";
import { CodeBlock, CopyButton } from "#/components/app/code-block";
import { ConfirmDialog, DialogField, FormDialog, Modal } from "#/components/app/dialog";
import { PageHeader } from "#/components/app/page";
import { StatusBadge, StatusDot } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";

/** Written in the help wherever status shows, so the word has one meaning. */
export const ONLINE_RULE = "Online means it called in within the last 2 minutes.";

/** An offline location is a problem only when checks run there or its alert is on. */
export function locationTone(location: Location): Tone | undefined {
  return location.attention ? "bad" : undefined;
}

export function LocationStatus({ location }: { location: Location }) {
  return <StatusBadge status={location.status} tone={locationTone(location)} />;
}

export function RunnerStatus({ runner }: { runner: Runner }) {
  return <StatusBadge status={runner.status} />;
}

/** A picker's locations, the organization's own first, under headings once there are both. */
export function locationGroups(locations: Location[]): { label?: string; locations: Location[] }[] {
  const own = locations.filter((l) => l.private);
  const shared = locations.filter((l) => !l.private);
  if (own.length === 0 || shared.length === 0) return [{ locations }];
  return [
    { label: "Your private locations", locations: own },
    { label: "Shared locations", locations: shared },
  ];
}

/** What a picked location's state means for work sent there, under the picker. */
export function LocationHint({ locations }: { locations: Location[] }) {
  const paused = locations.filter((l) => l.status === "paused");
  const down = locations.filter((l) => l.status === "offline" || l.status === "never_connected");
  if (paused.length === 0 && down.length === 0) return null;
  const names = (list: Location[]) => list.map((l) => l.name).join(", ");
  return (
    <FieldDescription>
      {paused.length > 0 &&
        `${names(paused)} ${paused.length === 1 ? "is" : "are"} paused, so runs there are skipped. `}
      {down.length > 0 &&
        `${names(down)} ${down.length === 1 ? "has" : "have"} no runner online, so runs there do not run until one connects.`}
    </FieldDescription>
  );
}

/** "2 of 16", or None when nothing is online to run anything. */
export function load(busy: number, total: number): string {
  return total > 0 ? `${busy} of ${total}` : "None";
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** The location's identifier, in code type, with a copy button. */
export function LocationId({ slug }: { slug: string }) {
  return (
    <span className="inline-flex items-center gap-0.5">
      <span className="font-mono type-meta text-foreground">{slug}</span>
      <CopyButton value={slug} label="Copy ID" className="-my-1 size-6" />
    </span>
  );
}

/** The header every view of one location shares. */
export function LocationHeader({ org, location, admin }: { org: string; location: Location; admin: boolean }) {
  const params = { org, locationId: location.id };
  const manage = location.private && admin;
  return (
    <PageHeader
      lead={<StatusDot status={location.status} tone={locationTone(location)} className="size-2.5" />}
      title={location.name}
      badge={<Badge variant="outline">{location.private ? "Private" : "Shared"}</Badge>}
      meta={[
        <LocationStatus key="status" location={location} />,
        <LocationId key="id" slug={location.slug} />,
        location.region || null,
        plural(location.checks, "check"),
        location.isolation === "sandbox" ? "Sandboxed" : null,
      ]}
      description={
        location.private ? undefined : "Run by this server's operator for every organization. You see your own work."
      }
      actions={
        manage && (
          <>
            <Button asChild>
              <Link to="/$org/settings/locations/$locationId/runners/new" params={params}>
                <Plus /> Add a runner
              </Link>
            </Button>
            <LocationMenu org={org} location={location} />
          </>
        )
      }
    />
  );
}

const JOB_KINDS: Record<Schemas["JobKind"], string> = {
  run: "Check run",
  trial: "Check test",
  explore: "AI draft",
  recording: "Recording",
  suite: "Suite unit",
  session: "Browser session",
};

const BROWSERS: Record<string, string> = { chromium: "Chromium", firefox: "Firefox", webkit: "WebKit" };

/** What a group of waiting work needs, in words. */
export function needs(row: QueueDepth): string {
  const parts = [JOB_KINDS[row.kind]];
  const browsers = row.browsers?.length ? row.browsers : row.browser ? [row.browser] : [];
  if (browsers.length > 0) parts.push(browsers.map((b) => BROWSERS[b] ?? b).join(" and "));
  if (row.labels.length > 0) parts.push(`labels ${row.labels.join(", ")}`);
  if (row.isolation === "sandbox") parts.push("sandboxed");
  return parts.join(", ");
}

export const READ_ONLY = "Only owners and admins can change this.";

/** Who may change a location: owners and admins of an unrestricted organization. */
export function isAdmin(organization: { restricted: boolean; role: string }): boolean {
  return !organization.restricted && (organization.role === "owner" || organization.role === "admin");
}

export function useLocationPatch(org: string, location: Location, success: string) {
  return useAction(
    (body: Schemas["LocationPatch"]) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/locations/{id}", { params: { path: { org, id: location.id } }, body })),
    { success, invalidates: [[...keys.org(org), "locations"]], inline: true },
  );
}

/**
 * Pause, resume and delete a location, from its header on every tab. A
 * location some check runs only at explains what blocks deleting it instead
 * of asking to confirm.
 */
export function LocationMenu({ org, location }: { org: string; location: Location }) {
  const navigate = useNavigate();
  const [pausing, setPausing] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const paused = location.status === "paused";
  const blocked = location.exclusiveChecks > 0;
  const checks = useQuery({ ...locationChecksQuery(org, location.id), enabled: deleting && blocked });
  const only = (checks.data ?? []).filter((check) => check.exclusive);
  const pause = useAction(
    (next: boolean) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/locations/{id}", {
          params: { path: { org, id: location.id } },
          body: { paused: next },
        }),
      ),
    {
      success: (updated) => (updated.pausedAt ? `${updated.name} paused` : `${updated.name} resumed`),
      invalidates: [[...keys.org(org), "locations"]],
      inline: true,
    },
  );
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/locations/{id}", { params: { path: { org, id: location.id } } })),
    {
      success: `${location.name} deleted`,
      invalidates: [[...keys.org(org), "locations"], keys.checks(org)],
      onSuccess: () => void navigate({ to: "/$org/settings/locations", params: { org } }),
      inline: true,
    },
  );
  const here = `${plural(location.checks, "check")} ${location.checks === 1 ? "runs" : "run"} here`;
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" size="icon" aria-label="More actions">
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {paused ? (
            <DropdownMenuItem onSelect={() => pause.mutate(false)}>
              <Play /> Resume location
            </DropdownMenuItem>
          ) : (
            <DropdownMenuItem onSelect={() => setPausing(true)}>
              <Pause /> Pause location…
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setDeleting(true)}>
            <Trash2 /> Delete location…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={pausing}
        onOpenChange={setPausing}
        title={`Pause ${location.name}?`}
        description={`Scheduled checks here are skipped without alerting and work waiting here is called off until you resume it, while its runners stay connected. ${here}; runs elsewhere continue. For running without alerting, use a maintenance window instead.`}
        action="Pause location"
        destructive={false}
        onConfirm={() => pause.mutateAsync(true)}
      />
      {blocked ? (
        <Modal
          open={deleting}
          onOpenChange={setDeleting}
          title={`${location.name} cannot be deleted yet`}
          description={`${plural(location.exclusiveChecks, "check")} ${location.exclusiveChecks === 1 ? "runs" : "run"} only here. Give ${location.exclusiveChecks === 1 ? "it" : "them"} another location first, or delete ${location.exclusiveChecks === 1 ? "it" : "them"}.`}
        >
          <ul className="flex flex-col divide-y rounded-md border">
            {checks.isPending ? (
              <li className="px-3 py-2.5 text-muted-foreground">Loading checks…</li>
            ) : (
              only.map((check) => (
                <li key={check.id} className="flex items-center justify-between gap-3 px-3 py-2.5">
                  <span className="truncate font-medium">{check.name}</span>
                  <Link
                    to="/$org/checks/$checkId/edit"
                    params={{ org, checkId: check.id }}
                    className="shrink-0 text-link hover:underline"
                  >
                    Edit locations
                  </Link>
                </li>
              ))
            )}
          </ul>
        </Modal>
      ) : (
        <ConfirmDialog
          open={deleting}
          onOpenChange={setDeleting}
          title={`Delete ${location.name}?`}
          description={`It is removed from ${plural(location.checks, "check")}, its ${plural(location.runnersTotal, "runner")} stop working and work waiting here is called off. Run history and reports keep its name. This cannot be undone.`}
          action="Delete location"
          onConfirm={() => remove.mutateAsync(undefined)}
        />
      )}
    </>
  );
}

/** Pause, resume, rename and revoke a runner, shared by its row and its page. */
export function useRunnerActions(org: string, runner: Runner) {
  const params = { path: { org, id: runner.id } };
  const invalidates = [[...keys.org(org), "locations"]];
  const pause = useAction(
    (paused: boolean) => unwrap(api.PATCH("/api/v1/orgs/{org}/runners/{id}", { params, body: { paused } })),
    {
      success: (updated) =>
        updated.pausedAt
          ? `${updated.name} paused; it finishes what it holds and takes nothing new`
          : `${updated.name} resumed`,
      invalidates,
    },
  );
  const revoke = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/runners/{id}", { params })), {
    success: `${runner.name} revoked`,
    invalidates,
    inline: true,
  });
  return { pause, revoke };
}

export function RenameRunnerDialog({
  org,
  runner,
  open,
  onOpenChange,
}: {
  org: string;
  runner: Runner;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState(runner.name);
  useEffect(() => {
    if (open) setName(runner.name);
  }, [open, runner.name]);
  const rename = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/runners/{id}", {
          params: { path: { org, id: runner.id } },
          body: { name: name.trim() },
        }),
      ),
    { success: "Runner renamed", invalidates: [[...keys.org(org), "locations"]], inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      size="sm"
      title={`Rename ${runner.name}`}
      description="The name is how this runner reads on every page and in alerts. Its token stays the same."
      submitLabel="Rename runner"
      errorTitle="Runner not renamed"
      submitDisabled={!name.trim() || name.trim() === runner.name}
      onSubmit={() => rename.mutateAsync(undefined)}
    >
      <DialogField name="name">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="runner-name">Name</FieldLabel>
            <Input
              id="runner-name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error)}
            />
          </Field>
        )}
      </DialogField>
    </FormDialog>
  );
}

export function RevokeRunnerDialog({
  runner,
  open,
  onOpenChange,
  onConfirm,
}: {
  runner: Runner;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onConfirm: () => unknown;
}) {
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={onOpenChange}
      title={`Revoke ${runner.name}?`}
      description="Its token stops working at once and every process started with it is refused. Jobs it holds go to another runner. It stays listed as revoked for 30 days. This cannot be undone."
      action="Revoke runner"
      onConfirm={onConfirm}
    />
  );
}

/** A runner row's menu: rename, pause or resume, revoke. */
export function RunnerMenu({ org, runner }: { org: string; runner: Runner }) {
  const { pause, revoke } = useRunnerActions(org, runner);
  const [renaming, setRenaming] = useState(false);
  const [revoking, setRevoking] = useState(false);
  if (runner.revokedAt) return null;
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${runner.name}`}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem onSelect={() => setRenaming(true)}>
            <Pencil /> Rename…
          </DropdownMenuItem>
          {runner.pausedAt ? (
            <DropdownMenuItem onSelect={() => pause.mutate(false)}>
              <Play /> Resume
            </DropdownMenuItem>
          ) : (
            <DropdownMenuItem onSelect={() => pause.mutate(true)}>
              <Pause /> Pause
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setRevoking(true)}>
            <Trash2 /> Revoke…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <RenameRunnerDialog org={org} runner={runner} open={renaming} onOpenChange={setRenaming} />
      <RevokeRunnerDialog
        runner={runner}
        open={revoking}
        onOpenChange={setRevoking}
        onConfirm={() => revoke.mutateAsync(undefined)}
      />
    </>
  );
}

/** What changes the commands that start a runner. */
export type InstallOptions = {
  concurrency: number;
  browsers: number;
  labels: string;
  privateTargets: boolean;
  sandboxRuntime: "docker" | "podman";
  sandboxImage: string;
};

export type InstallTarget = {
  origin: string;
  token: string;
  runner: string;
  image: string;
  sandboxed: boolean;
};

/** The runner's environment, one `NAME=value` per entry, defaults left out. */
function environment(target: InstallTarget, options: InstallOptions): [string, string][] {
  const labels = options.labels
    .split(",")
    .map((label) => label.trim())
    .filter(Boolean)
    .join(",");
  const env: [string, string][] = [
    ["FERRICHECK_URL", target.origin],
    ["FERRICHECK_RUNNER_TOKEN", target.token],
  ];
  if (options.concurrency !== 16) env.push(["FERRICHECK_RUNNER_CONCURRENCY", String(options.concurrency)]);
  if (options.browsers !== 2) env.push(["FERRICHECK_RUNNER_BROWSERS", String(options.browsers)]);
  if (labels) env.push(["FERRICHECK_RUNNER_LABELS", labels]);
  if (options.privateTargets) env.push(["FERRICHECK_ALLOW_PRIVATE_TARGETS", "true"]);
  env.push(["FERRICHECK_RUNNER_LISTEN", "0.0.0.0:9465"]);
  if (target.sandboxed) {
    env.push(["FERRICHECK_SANDBOX", options.sandboxRuntime]);
    env.push(["FERRICHECK_SANDBOX_IMAGE", options.sandboxImage || "<job image, pinned by digest>"]);
    env.push(["FERRICHECK_RUNNER_WORK_DIR", "/var/lib/ferricheck"]);
  }
  return env;
}

export type InstallCommands = Record<"docker" | "compose" | "kubernetes" | "systemd" | "binary", string>;

export function installCommands(target: InstallTarget, options: InstallOptions): InstallCommands {
  const env = environment(target, options);
  const socket = options.sandboxRuntime === "podman" ? "/run/podman/podman.sock" : "/var/run/docker.sock";
  const volumes = target.sandboxed ? [`${socket}:/var/run/docker.sock`, "/var/lib/ferricheck:/var/lib/ferricheck"] : [];
  const docker = [
    `docker run -d --name ferricheck-${target.runner} --restart unless-stopped`,
    ...env.map(([name, value]) => `  -e ${name}=${value}`),
    ...volumes.map((volume) => `  -v ${volume}`),
    `  ${target.image} runner`,
  ].join(" \\\n");
  const compose = [
    "services:",
    `  ${target.runner}:`,
    `    image: ${target.image}`,
    "    command: runner",
    "    restart: unless-stopped",
    "    environment:",
    ...env.map(([name, value]) => `      ${name}: "${value}"`),
    ...(volumes.length > 0 ? ["    volumes:", ...volumes.map((volume) => `      - ${volume}`)] : []),
  ].join("\n");
  const kubernetes = [
    "apiVersion: v1",
    "kind: Secret",
    "metadata:",
    `  name: ferricheck-${target.runner}`,
    "stringData:",
    `  token: ${target.token}`,
    "---",
    "apiVersion: apps/v1",
    "kind: Deployment",
    "metadata:",
    `  name: ferricheck-${target.runner}`,
    "spec:",
    "  replicas: 1",
    "  selector:",
    `    matchLabels: { app: ferricheck-${target.runner} }`,
    "  template:",
    "    metadata:",
    `      labels: { app: ferricheck-${target.runner} }`,
    "    spec:",
    "      containers:",
    "        - name: runner",
    `          image: ${target.image}`,
    '          args: ["runner"]',
    "          env:",
    ...env.flatMap(([name, value]) =>
      name === "FERRICHECK_RUNNER_TOKEN"
        ? [
            `            - name: ${name}`,
            `              valueFrom: { secretKeyRef: { name: ferricheck-${target.runner}, key: token } }`,
          ]
        : [`            - name: ${name}`, `              value: "${value}"`],
    ),
    "          ports: [{ name: health, containerPort: 9465 }]",
    "          livenessProbe: { httpGet: { path: /healthz, port: health } }",
    "          readinessProbe: { httpGet: { path: /readyz, port: health } }",
  ].join("\n");
  const systemd = [
    "# /etc/systemd/system/ferricheck-runner.service",
    "[Unit]",
    "Description=ferricheck runner",
    "After=network-online.target",
    "Wants=network-online.target",
    "",
    "[Service]",
    ...env.map(([name, value]) => `Environment=${name}=${value}`),
    "ExecStart=/usr/local/bin/ferricheck runner",
    "Restart=always",
    "User=ferricheck",
    "",
    "[Install]",
    "WantedBy=multi-user.target",
  ].join("\n");
  const binary = [...env.map(([name, value]) => `${name}=${value}`), "ferricheck runner"].join(" \\\n");
  return { docker, compose, kubernetes, systemd, binary };
}

const PLATFORMS: { value: keyof InstallCommands; label: string; note: string }[] = [
  {
    value: "docker",
    label: "Docker",
    note: "The image has ferridriver and Chromium. One container is one runner.",
  },
  {
    value: "compose",
    label: "Docker Compose",
    note: "Add the service to a compose file on a machine inside the network, then docker compose up -d.",
  },
  {
    value: "kubernetes",
    label: "Kubernetes",
    note: "kubectl apply -f this file. Replicas share the token and read as this one runner.",
  },
  {
    value: "systemd",
    label: "Linux service",
    note: "Then sudo systemctl enable --now ferricheck-runner. The machine needs ferricheck and ferridriver on its path.",
  },
  {
    value: "binary",
    label: "Binary",
    note: "In a shell on the machine. Browser checks need ferridriver and its browsers: ferridriver install --with-deps chromium.",
  },
];

/** The same commands, one tab per way of running a runner. */
export function InstallTabs({ commands }: { commands: InstallCommands }) {
  return (
    <Tabs defaultValue="docker" className="gap-4">
      <TabsList variant="line" className="-mx-1">
        {PLATFORMS.map((platform) => (
          <TabsTrigger key={platform.value} value={platform.value}>
            {platform.label}
          </TabsTrigger>
        ))}
      </TabsList>
      {PLATFORMS.map((platform) => (
        <TabsContent key={platform.value} value={platform.value} className="flex flex-col gap-3">
          <CodeBlock code={commands[platform.value]} label={`Copy ${platform.label} command`} />
          <p className="type-meta text-muted-foreground">{platform.note}</p>
        </TabsContent>
      ))}
    </Tabs>
  );
}

/** How to bring outdated runners to the control plane's version, safely. */
export function UpgradeModal({
  open,
  onOpenChange,
  version,
  image,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  version: string;
  image: string;
}) {
  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      size="lg"
      title={`Upgrade runners to ${version}`}
      description="Replace one runner at a time: pause it, wait until it runs nothing, then start the new version with the same token and resume it."
    >
      <Tabs defaultValue="docker" className="gap-4">
        <TabsList variant="line" className="-mx-1">
          <TabsTrigger value="docker">Docker</TabsTrigger>
          <TabsTrigger value="kubernetes">Kubernetes</TabsTrigger>
          <TabsTrigger value="binary">Binary</TabsTrigger>
        </TabsList>
        <TabsContent value="docker">
          <CodeBlock
            code={`docker pull ${image}\ndocker stop ferricheck-<runner> && docker rm ferricheck-<runner>\n# then the same docker run as before, with ${image}`}
          />
        </TabsContent>
        <TabsContent value="kubernetes">
          <CodeBlock code={`kubectl set image deployment/ferricheck-<runner> runner=${image}`} />
        </TabsContent>
        <TabsContent value="binary">
          <CodeBlock
            code={`# install ferricheck ${version} over the old binary, then\nsudo systemctl restart ferricheck-runner`}
          />
        </TabsContent>
      </Tabs>
    </Modal>
  );
}

/** Lowercase letters, digits and dashes, as the server keeps a location's ID. */
export function slugOf(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+/, "")
    .slice(0, 40)
    .replace(/-+$/, "");
}

export function NewLocationDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const [name, setName] = useState("");
  const [slug, setSlug] = useState<string>();
  const [region, setRegion] = useState("");
  const [sandboxed, setSandboxed] = useState(false);
  const id = slug ?? slugOf(name);
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations", {
          params: { path: { org } },
          body: { name: name.trim(), slug: id, region, isolation: sandboxed ? "sandbox" : "process" },
        }),
      ),
    {
      success: (location) => `${location.name} created`,
      invalidates: [[...keys.org(org), "locations"]],
      onSuccess: (location) =>
        void navigate({
          to: "/$org/settings/locations/$locationId/runners/new",
          params: { org, locationId: location.id },
        }),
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
          setSlug(undefined);
          setRegion("");
          setSandboxed(false);
        }
      }}
      title="New private location"
      description="A place inside your own network. You run its runners there, and checks at it reach what that network reaches."
      submitLabel="Create location"
      errorTitle="Location not created"
      submitDisabled={!name.trim()}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <DialogField name="name">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="location-name">Name</FieldLabel>
            <Input
              id="location-name"
              placeholder="Office network"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoComplete="off"
              aria-invalid={Boolean(error)}
            />
          </Field>
        )}
      </DialogField>
      <DialogField name="slug">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="location-slug">ID</FieldLabel>
            <Input
              id="location-slug"
              placeholder="office-network"
              value={id}
              onChange={(e) => setSlug(slugOf(e.target.value) || e.target.value.toLowerCase())}
              autoComplete="off"
              spellCheck={false}
              className="font-mono"
              aria-invalid={Boolean(error)}
            />
            {!error && (
              <FieldDescription>
                What the CLI, deploy files and the API call it. It cannot change later.
              </FieldDescription>
            )}
          </Field>
        )}
      </DialogField>
      <Field>
        <FieldLabel htmlFor="location-region">Region</FieldLabel>
        <Input
          id="location-region"
          placeholder="Berlin"
          value={region}
          onChange={(e) => setRegion(e.target.value)}
          autoComplete="off"
        />
        <FieldDescription>Optional. Shown beside the name.</FieldDescription>
      </Field>
      <Field orientation="horizontal" className="justify-between">
        <div className="flex flex-col gap-1">
          <FieldLabel htmlFor="location-sandbox">Run customer code only in sandboxes</FieldLabel>
          <FieldDescription>
            Suites, sessions and browser checks then go only to runners that start a fresh container per job.
          </FieldDescription>
        </div>
        <Switch id="location-sandbox" checked={sandboxed} onCheckedChange={setSandboxed} />
      </Field>
    </FormDialog>
  );
}
