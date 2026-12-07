import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { CircleStop, MoreHorizontal, Pause, Pencil, Play, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, locationChecksQuery } from "#/api/queries";
import type { Location, QueueDepth, Runner } from "#/api/queries";
import { CodeBlock, CopyButton } from "#/components/app/code-block";
import { ConfirmDialog, DialogField, FormDialog, Modal } from "#/components/app/dialog";
import { PageHeader, Panel, Section } from "#/components/app/page";
import { StatusBadge, StatusDot, TEXT } from "#/components/app/status";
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
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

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

/** Whether some runner at the location carries every one of `labels`. */
export function carriesLabels(location: Location, labels: string[]): boolean {
  return location.runnerLabels.some((carried) => labels.every((label) => carried.includes(label)));
}

/**
 * What a picked location's state means for work sent there, under the
 * picker: paused, no runner online, or no runner carrying the labels the
 * check requires. A hint, never a refusal: a runner may join later.
 */
export function LocationHint({ locations, labels = [] }: { locations: Location[]; labels?: string[] }) {
  const paused = locations.filter((l) => l.status === "paused");
  const down = locations.filter((l) => l.status === "offline" || l.status === "never_connected");
  const unlabelled =
    labels.length > 0
      ? locations.filter((l) => !paused.includes(l) && !down.includes(l) && !carriesLabels(l, labels))
      : [];
  if (paused.length === 0 && down.length === 0 && unlabelled.length === 0) return null;
  const names = (list: Location[]) => list.map((l) => l.name).join(", ");
  return (
    <FieldDescription>
      {paused.length > 0 &&
        `${names(paused)} ${paused.length === 1 ? "is" : "are"} paused, so runs there are skipped. `}
      {down.length > 0 &&
        `${names(down)} ${down.length === 1 ? "has" : "have"} no runner online, so runs there do not run until one connects. `}
      {unlabelled.length > 0 &&
        `No runner at ${names(unlabelled)} carries ${labels.length === 1 ? "the label" : "every label"} ${labels.join(", ")}, so runs there wait and are recorded as not run.`}
    </FieldDescription>
  );
}

/** Outdated or Unsupported beside a runner still listed, when its version is behind. */
export function VersionBadge({ runner }: { runner: Runner }) {
  if (runner.revokedAt) return null;
  if (runner.versionStatus === "unsupported")
    return (
      <Badge variant="outline" className={cn("shrink-0 border-bad/40", TEXT.bad)}>
        Unsupported
      </Badge>
    );
  if (runner.versionStatus === "outdated")
    return (
      <Badge variant="outline" className="shrink-0">
        Outdated
      </Badge>
    );
  return null;
}

/** A location key as it can be shown after it was made: its prefix and last four characters. */
export function keySuffix(key: { lastFour: string }): string {
  return `fcl_…${key.lastFour}`;
}

export function keyExpired(key: { expiresAt?: string | null }): boolean {
  return Boolean(key.expiresAt && new Date(key.expiresAt).getTime() <= Date.now());
}

/** "2 of 16", or None when nothing is online to run anything. */
export function load(busy: number, total: number): string {
  return total > 0 ? `${busy} of ${total}` : "None";
}

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

/**
 * "Every project", or the projects a location is limited to, as far as the
 * caller reaches them: named up to `named` of them, else counted.
 */
export function grantSummary(grant: Location["grant"], named = 2): string {
  if (grant.allProjects) return "Every project";
  const names = grant.projects.map((project) => project.name);
  const total = names.length + grant.hiddenProjects;
  if (total === 0) return "No project";
  if (grant.hiddenProjects === 0 && names.length <= named) return names.join(" and ");
  return plural(total, "project");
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
        location.grant.allProjects ? null : `Limited to ${grantSummary(location.grant)}`,
        location.private && location.minRunnerVersion ? `Runners ${location.minRunnerVersion} or later` : null,
      ]}
      description={
        location.private ? undefined : "Run by this server's operator for every organization. You see your own work."
      }
      actions={
        manage && (
          <>
            <Button asChild>
              <Link to="/$org/locations/$locationId/runners/new" params={params}>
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
  suite: "Suite unit",
  session: "Browser session",
  listing: "Suite listing",
};

const BROWSERS: Record<string, string> = {
  chromium: "Chromium",
  firefox: "Firefox",
  webkit: "WebKit",
  lightpanda: "Lightpanda",
};

const BROWSER_SHORT: Record<string, string> = {
  chromium: "Cr",
  firefox: "Ff",
  webkit: "Wk",
  lightpanda: "Lp",
};

/** Short code + full display name for a browser engine reported by runners. */
export function browserInfo(engine: string): { short: string; label: string } {
  const key = engine.toLowerCase();
  return {
    short: BROWSER_SHORT[key] ?? engine.slice(0, 2).toUpperCase(),
    label: BROWSERS[key] ?? engine,
  };
}

/** Crisp browser capability pills (`Cr`, `Ff`, `Wk`, `Lp`) with full engine names on hover. */
export function BrowserCapabilityBadges({
  browsers,
  full = false,
  empty = false,
}: {
  browsers?: readonly string[] | null;
  /** Show full engine names beside the short codes (for detail panels). */
  full?: boolean;
  /** Render a muted dash when no browsers are reported. */
  empty?: boolean;
}) {
  const list = browsers ?? [];
  if (list.length === 0) {
    return empty ? <span className="text-faint">—</span> : null;
  }
  return (
    <span className="inline-flex flex-wrap items-center gap-1">
      {list.map((engine) => {
        const info = browserInfo(engine);
        return (
          <Tooltip key={engine}>
            <TooltipTrigger asChild>
              <Badge
                variant="outline"
                className="h-5 gap-1 px-1.5 font-mono text-[11px] font-medium text-foreground"
                aria-label={info.label}
              >
                <span>{info.short}</span>
                {full && <span className="font-sans font-normal text-muted-foreground">{info.label}</span>}
              </Badge>
            </TooltipTrigger>
            <TooltipContent>{info.label}</TooltipContent>
          </Tooltip>
        );
      })}
    </span>
  );
}

/** Distinct `ferridriver` versions reported by online runners at a location. */
export function FerridriverVersionBadges({ versions }: { versions?: readonly string[] | null }) {
  const list = versions ?? [];
  if (list.length === 0) return null;
  return (
    <span className="inline-flex flex-wrap items-center gap-1">
      {list.map((version) => {
        const display = version.startsWith("v") ? version : `v${version}`;
        return (
          <Tooltip key={version}>
            <TooltipTrigger asChild>
              <Badge variant="secondary" className="h-5 px-1.5 font-mono text-[11px] font-normal text-muted-foreground">
                fd {display}
              </Badge>
            </TooltipTrigger>
            <TooltipContent>{`ferridriver ${version}`}</TooltipContent>
          </Tooltip>
        );
      })}
    </span>
  );
}

/** Wayland (`wlandr`) live-session display pill, with version details on hover. */
export function WaylandCapabilityBadge({
  available,
  version,
  compact = true,
  showUnavailable = false,
}: {
  available?: boolean;
  /** `wlandr` version reported by a specific runner, shown in the tooltip. */
  version?: string | null;
  /** Compact table-cell height (`h-5`) vs standard badge height for detail panels. */
  compact?: boolean;
  /** Render a muted "Screencast only" state when unavailable (for detail panels). */
  showUnavailable?: boolean;
}) {
  const trimmed = version?.trim();
  const hasWayland = Boolean(available || trimmed);
  if (!hasWayland) {
    return showUnavailable ? <span className="type-meta text-faint">Screencast only</span> : null;
  }
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Badge
          variant="outline"
          className={cn("gap-1 font-medium text-foreground", compact && "h-5 px-1.5 text-[11px]")}
        >
          Wayland
        </Badge>
      </TooltipTrigger>
      <TooltipContent>
        {trimmed
          ? `Native Wayland live sessions (wlandr ${trimmed})`
          : "Native Wayland live sessions (wland) available"}
      </TooltipContent>
    </Tooltip>
  );
}

/** Combined browser + ferridriver + Wayland capability cell for location tables. */
export function LocationCapabilitiesCell({ location }: { location: Location }) {
  const hasBrowsers = (location.browsers?.length ?? 0) > 0;
  const hasVersions = (location.ferridriverVersions?.length ?? 0) > 0;
  const hasWayland = Boolean(location.wlandAvailable);
  if (!hasBrowsers && !hasVersions && !hasWayland) {
    return <span className="text-faint">—</span>;
  }
  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      <BrowserCapabilityBadges browsers={location.browsers} />
      <FerridriverVersionBadges versions={location.ferridriverVersions} />
      <WaylandCapabilityBadge available={hasWayland} />
    </span>
  );
}

/** Capabilities & Runner Summary panel for shared / embedded locations (where the Runners tab is hidden). */
export function LocationCapabilitiesPanel({ location }: { location: Location }) {
  const browsers = location.browsers ?? [];
  const fdVersions = location.ferridriverVersions ?? [];
  return (
    <Section id="capabilities" title="Capabilities & runners">
      <Panel className="grid gap-4 p-4 sm:grid-cols-2 lg:grid-cols-4">
        <div className="flex flex-col gap-1.5">
          <span className="type-meta text-muted-foreground">Browsers installed</span>
          <div>
            {browsers.length > 0 ? (
              <BrowserCapabilityBadges browsers={browsers} full />
            ) : (
              <span className="type-meta text-faint">None reported</span>
            )}
          </div>
        </div>
        <div className="flex flex-col gap-1.5">
          <span className="type-meta text-muted-foreground">ferridriver</span>
          <div className="flex flex-wrap items-center gap-1">
            {fdVersions.length > 0 ? (
              fdVersions.map((version) => (
                <Badge key={version} variant="secondary" className="font-mono type-meta font-normal">
                  {version.startsWith("v") ? version : `v${version}`}
                </Badge>
              ))
            ) : (
              <span className="type-meta text-faint">Not reported</span>
            )}
          </div>
        </div>
        <div className="flex flex-col gap-1.5">
          <span className="type-meta text-muted-foreground">Online runners</span>
          <span className="font-medium tabular-nums">
            {plural(location.runnersOnline, "runner")}
            {location.slots > 0 && (
              <span className="ml-1.5 font-normal text-muted-foreground">({plural(location.slots, "slot")})</span>
            )}
          </span>
        </div>
        <div className="flex flex-col gap-1.5">
          <span className="type-meta text-muted-foreground">Runtime & isolation</span>
          <span className="flex flex-wrap items-center gap-1.5">
            <Badge variant="outline">{location.isolation === "sandbox" ? "Sandboxed" : "Processes"}</Badge>
            <WaylandCapabilityBadge available={location.wlandAvailable} compact={false} showUnavailable />
            {location.versions.length > 0 && (
              <span className="font-mono type-meta text-muted-foreground">{location.versions.join(", ")}</span>
            )}
          </span>
        </div>
      </Panel>
    </Section>
  );
}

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
      onSuccess: () => void navigate({ to: "/$org/locations", params: { org } }),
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
                    to="/$org/$project/checks/$checkId/edit"
                    params={{ org, project: check.projectSlug, checkId: check.id }}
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
          description={`It is removed from ${plural(location.checks, "check")}, its ${plural(location.runnersTotal, "runner")} stop, its keys stop working and work waiting here is called off. Run history and reports keep its name. This cannot be undone.`}
          action="Delete location"
          onConfirm={() => remove.mutateAsync(undefined)}
        />
      )}
    </>
  );
}

/** Pause, resume, drain and remove a runner, shared by its row and its page. */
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
  const drain = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/runners/{id}/drain", { params })), {
    success: `${runner.name} is draining; it stops once its jobs finish`,
    invalidates,
    inline: true,
  });
  const remove = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/runners/{id}", { params })), {
    success: `${runner.name} removed`,
    invalidates,
    inline: true,
  });
  return { pause, drain, remove };
}

/** Draining needs a runner connected to hear it. */
export function canDrain(runner: Runner): boolean {
  return !runner.revokedAt && !runner.drainAt && runner.online;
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
      description="The name is how this runner reads on every page and in alerts. Nothing changes on the runner itself."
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

export function RemoveRunnerDialog({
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
      title={`Remove ${runner.name}?`}
      description={
        runner.registered
          ? `It is disconnected and its process stops. Jobs it holds go to another runner. A process started with ${runner.keyName ? `the key ${runner.keyName}` : "its key"} can join again as a new runner; revoke the key to stop that. It stays listed as removed for 30 days.`
          : "Its token stops working at once and every process started with it stops. Jobs it holds go to another runner. It stays listed as removed for 30 days. This cannot be undone."
      }
      action="Remove runner"
      onConfirm={onConfirm}
    />
  );
}

export function DrainRunnerDialog({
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
  const running = runner.inFlight > 0 ? `its ${plural(runner.inFlight, "running job")}` : "what it is running";
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={onOpenChange}
      title={`Drain and stop ${runner.name}?`}
      description={`It finishes ${running}, takes no more work, and exits. Whatever started it may start a replacement, which joins as a new runner.`}
      action="Drain and stop"
      destructive={false}
      onConfirm={onConfirm}
    />
  );
}

/** A runner row's menu: rename, pause or resume, drain, remove. */
export function RunnerMenu({ org, runner }: { org: string; runner: Runner }) {
  const { pause, drain, remove } = useRunnerActions(org, runner);
  const [renaming, setRenaming] = useState(false);
  const [draining, setDraining] = useState(false);
  const [removing, setRemoving] = useState(false);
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
          {canDrain(runner) && (
            <DropdownMenuItem onSelect={() => setDraining(true)}>
              <CircleStop /> Drain and stop…
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
            <Trash2 /> Remove…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <RenameRunnerDialog org={org} runner={runner} open={renaming} onOpenChange={setRenaming} />
      <DrainRunnerDialog
        runner={runner}
        open={draining}
        onOpenChange={setDraining}
        onConfirm={() => drain.mutateAsync(undefined)}
      />
      <RemoveRunnerDialog
        runner={runner}
        open={removing}
        onOpenChange={setRemoving}
        onConfirm={() => remove.mutateAsync(undefined)}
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
  /** The location key, once it is known; the commands read it from the environment otherwise. */
  key?: string;
  /** Names the Kubernetes objects: the location's ID. */
  slug: string;
  image: string;
  sandboxed: boolean;
};

export type InstallCommands = Record<"docker" | "compose" | "kubernetes" | "systemd" | "binary", string>;

/** Where every runner keeps its work, and the id that makes a restart the same runner. */
const WORK_DIR = "/var/lib/ferricheck";

/** The runner's environment, one `NAME=value` per entry, defaults left out. */
function environment(target: InstallTarget, options: InstallOptions, key: string): [string, string][] {
  const labels = options.labels
    .split(",")
    .map((label) => label.trim())
    .filter(Boolean)
    .join(",");
  const env: [string, string][] = [
    ["FERRICHECK_URL", target.origin],
    ["FERRICHECK_LOCATION_KEY", key],
  ];
  if (options.concurrency !== 16) env.push(["FERRICHECK_RUNNER_CONCURRENCY", String(options.concurrency)]);
  if (options.browsers !== 2) env.push(["FERRICHECK_RUNNER_BROWSERS", String(options.browsers)]);
  if (labels) env.push(["FERRICHECK_RUNNER_LABELS", labels]);
  if (options.privateTargets) env.push(["FERRICHECK_ALLOW_PRIVATE_TARGETS", "true"]);
  env.push(["FERRICHECK_RUNNER_LISTEN", "0.0.0.0:9465"]);
  if (target.sandboxed) {
    env.push(["FERRICHECK_SANDBOX", options.sandboxRuntime]);
    env.push(["FERRICHECK_SANDBOX_IMAGE", options.sandboxImage || "<job image, pinned by digest>"]);
  }
  return env;
}

export function installCommands(target: InstallTarget, options: InstallOptions): InstallCommands {
  const work: [string, string] = ["FERRICHECK_RUNNER_WORK_DIR", WORK_DIR];
  // Shells and Compose read a key kept out of the command from the environment.
  const shell = environment(target, options, target.key ?? "$FERRICHECK_LOCATION_KEY");
  const socket = options.sandboxRuntime === "podman" ? "/run/podman/podman.sock" : "/var/run/docker.sock";
  // A sandbox shares each job's directory at the same path on the host.
  const volumes = target.sandboxed
    ? [`${socket}:/var/run/docker.sock`, `${WORK_DIR}:${WORK_DIR}`]
    : [`ferricheck-runner:${WORK_DIR}`];
  const docker = [
    `docker run -d --name ferricheck-runner --hostname "$(hostname)" --restart unless-stopped`,
    ...[...shell, work].map(([name, value]) =>
      value.startsWith("$") ? `  -e ${name}="${value}"` : `  -e ${name}=${value}`,
    ),
    ...volumes.map((volume) => `  -v ${volume}`),
    `  ${target.image} ferricheck runner`,
  ].join(" \\\n");
  const compose = [
    "services:",
    "  runner:",
    `    image: ${target.image}`,
    "    command: ferricheck runner",
    "    restart: unless-stopped",
    "    environment:",
    ...environment(target, options, target.key ?? "${FERRICHECK_LOCATION_KEY}")
      .concat([work])
      .map(([name, value]) => `      ${name}: "${value}"`),
    "    volumes:",
    ...volumes.map((volume) => `      - ${volume}`),
    ...(target.sandboxed ? [] : ["volumes:", "  ferricheck-runner: {}"]),
  ].join("\n");
  const name = `ferricheck-${target.slug}`;
  const kubernetes = [
    ...(target.key
      ? ["apiVersion: v1", "kind: Secret", "metadata:", `  name: ${name}`, "stringData:", `  key: ${target.key}`, "---"]
      : [`# kubectl create secret generic ${name} --from-literal=key="$FERRICHECK_LOCATION_KEY"`]),
    "apiVersion: apps/v1",
    "kind: Deployment",
    "metadata:",
    `  name: ${name}`,
    "spec:",
    "  replicas: 2",
    "  selector:",
    `    matchLabels: { app: ${name} }`,
    "  template:",
    "    metadata:",
    `      labels: { app: ${name} }`,
    "    spec:",
    "      terminationGracePeriodSeconds: 150",
    "      containers:",
    "        - name: runner",
    `          image: ${target.image}`,
    '          args: ["ferricheck", "runner"]',
    "          env:",
    ...[...environment(target, options, ""), work].flatMap(([variable, value]) =>
      variable === "FERRICHECK_LOCATION_KEY"
        ? [`            - name: ${variable}`, `              valueFrom: { secretKeyRef: { name: ${name}, key: key } }`]
        : [`            - name: ${variable}`, `              value: "${value}"`],
    ),
    `          volumeMounts: [{ name: work, mountPath: ${WORK_DIR} }]`,
    "          ports: [{ name: health, containerPort: 9465 }]",
    "          livenessProbe: { httpGet: { path: /healthz, port: health } }",
    "          readinessProbe: { httpGet: { path: /readyz, port: health } }",
    "      volumes: [{ name: work, emptyDir: {} }]",
  ].join("\n");
  const systemd = [
    "# /etc/systemd/system/ferricheck-runner.service",
    "[Unit]",
    "Description=ferricheck runner",
    "After=network-online.target",
    "Wants=network-online.target",
    "",
    "[Service]",
    ...[...environment(target, options, target.key ?? "<location key>"), work].map(
      ([variable, value]) => `Environment=${variable}=${value}`,
    ),
    "ExecStart=/usr/local/bin/ferricheck runner",
    "Restart=always",
    "User=ferricheck",
    "StateDirectory=ferricheck",
    "",
    "[Install]",
    "WantedBy=multi-user.target",
  ].join("\n");
  const binary = [...shell.map(([variable, value]) => `${variable}=${value}`), "ferricheck runner"].join(" \\\n");
  return { docker, compose, kubernetes, systemd, binary };
}

const PLATFORMS: { value: keyof InstallCommands; label: string }[] = [
  { value: "docker", label: "Docker" },
  { value: "compose", label: "Docker Compose" },
  { value: "kubernetes", label: "Kubernetes" },
  { value: "systemd", label: "Linux service" },
  { value: "binary", label: "Binary" },
];

export const RUNNER_NOTES: Record<keyof InstallCommands, string> = {
  docker:
    "The official ferricheck-runner and ferricheck-job images include ferridriver, Chromium, and wlandr for native Wayland live browser sessions (wland) with no extra container privileges. Each container joins as a runner of its own, named after the machine.",
  compose:
    "Add the service to a compose file on a machine inside the network, then docker compose up -d. The official runner and job images bundle wlandr for native Wayland live browser sessions (wland) with no extra privileges.",
  kubernetes:
    "kubectl apply -f this file. Each pod joins as a runner of its own, named after the pod; scale replicas freely. The official runner and job images bundle wlandr for native Wayland live browser sessions (wland) with no extra pod privileges.",
  systemd:
    "Then sudo systemctl enable --now ferricheck-runner. The machine needs ferricheck and ferridriver on its path; add wlandr on Linux for native Wayland live browser sessions (wland).",
  binary:
    "In a shell on the machine. Browser checks need ferridriver and its browsers: ferridriver install --with-deps chromium.",
};

/** The same commands, one tab per way of running a runner or an agent. */
export function InstallTabs({
  commands,
  notes = RUNNER_NOTES,
  extras,
}: {
  commands: InstallCommands;
  notes?: Record<keyof InstallCommands, string>;
  /** Optional per-tab supplementary content (such as collapsed disclosures) rendered beneath the note. */
  extras?: Partial<Record<keyof InstallCommands, ReactNode>>;
}) {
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
          <p className="type-meta text-muted-foreground">{notes[platform.value]}</p>
          {extras?.[platform.value]}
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
      description="Replace one runner at a time. Stopping one lets it finish its jobs first; started again with the same key and work directory, it is the same runner."
    >
      <Tabs defaultValue="docker" className="gap-4">
        <TabsList variant="line" className="-mx-1">
          <TabsTrigger value="docker">Docker</TabsTrigger>
          <TabsTrigger value="kubernetes">Kubernetes</TabsTrigger>
          <TabsTrigger value="binary">Binary</TabsTrigger>
        </TabsList>
        <TabsContent value="docker">
          <CodeBlock
            code={`docker pull ${image}\ndocker stop -t 150 ferricheck-runner && docker rm ferricheck-runner\n# then the same docker run as before, with ${image}`}
          />
        </TabsContent>
        <TabsContent value="kubernetes">
          <CodeBlock code={`kubectl set image deployment/ferricheck-<location ID> runner=${image}`} />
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
          to: "/$org/locations/$locationId/runners/new",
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
