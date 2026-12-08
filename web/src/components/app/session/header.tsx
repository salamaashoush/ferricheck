import { Link } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ShareButton } from "#/components/app/share-dialog";
import { Clock, Copy, Eye, FileKey, Hand, MoreHorizontal, Save, Square, Trash2 } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { keys, sessionTimelineQuery, tunnelQuery } from "#/api/queries";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { PageHeader, Panel, Section } from "#/components/app/page";
import type { ActiveDisplay } from "#/components/app/recorder/socket";
import { useLive, useOptionalLive } from "#/components/app/session/live";
import { geolocationLabel } from "#/components/app/session/presets";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { Elapsed, Remaining, Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Spinner } from "#/components/ui/spinner";
import { useAction } from "#/hooks/use-action";
import { clientsText, endedWhy, isOpen, kindLabel, may, sessionTitle, startedBy } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";
import { ms } from "#/lib/format";
import { useServerMeta } from "#/lib/meta";
import { toast } from "sonner";

const EXTEND = [
  { seconds: 900, label: "15 minutes" },
  { seconds: 1800, label: "30 minutes" },
  { seconds: 3600, label: "1 hour" },
];

/** Who drives the page now, as one person's own control. */
const drivenBy = (session: BrowserSession, me: string | undefined) =>
  session.driver ? (session.driver.userId === me ? "you" : session.driver.name) : undefined;

/** The display transport active for the session, or requested while starting. */
function displayLabel(session: BrowserSession, liveActive: ActiveDisplay | undefined, open: boolean): string {
  const active = (open ? liveActive : undefined) ?? session.activeDisplay ?? undefined;
  if (active === "wayland") return "Wayland (wland)";
  if (active === "screencast") return "Screencast";
  if (session.display === "screencast") return "Screencast";
  if (session.display === "wayland") return "Wayland (wland)";
  return "Auto (Wayland)";
}

/** The session's name, status and facts, with what the reader may do. */
export function SessionHeader({
  org,
  project,
  session,
  me,
}: {
  org: string;
  project: string;
  session: BrowserSession;
  me: string | undefined;
}) {
  const live = useLive();
  const open = isOpen(session);
  const { data: tunnelDetail } = useQuery({
    ...tunnelQuery(org, project, session.tunnel?.id ?? ""),
    enabled: Boolean(session.tunnel),
    refetchInterval: (query) => (open && query.state.data && query.state.data.agentsOnline === 0 ? 3000 : false),
  });
  const path = { params: { path: { org, project, id: session.id } } };
  const invalidates = [keys.sessions(org)];
  const take = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control", path)), {
    invalidates,
  });
  const release = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control", path)),
    { invalidates },
  );
  const end = useAction(
    (discard: boolean) =>
      unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/end", { ...path, body: { discard } })),
    { invalidates, inline: true },
  );
  const extend = useAction(
    (seconds: number) =>
      unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/extend", { ...path, body: { seconds } })),
    { invalidates, success: (s) => `The session can run until ${ms(s.maxSeconds * 1000)} in` },
  );
  const [ending, setEnding] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const [saving, setSaving] = useState(false);
  const sessionLive = session.status === "live" && !session.stopRequested;
  const mine = session.driver?.userId !== undefined && session.driver.userId === me;
  const someoneElse = session.driver !== null && session.driver !== undefined && !mine;
  const watching = sessionLive && live.connection === "live";
  const limitUntil = session.limitAt ? Date.parse(session.limitAt) : undefined;
  const idleUntil = session.idleAt ? Date.parse(session.idleAt) : undefined;
  const idleSoon = idleUntil !== undefined && (limitUntil === undefined || idleUntil < limitUntil);
  const why = endedWhy(session);
  const activeDevice =
    open && live.emulation !== null ? (live.emulation.device ?? undefined) : (session.device ?? undefined);
  const activeColorScheme = (open ? live.emulation?.colorScheme : undefined) ?? session.colorScheme ?? undefined;
  const activeGeo = open && live.emulation !== null ? live.emulation.geolocation : (session.geolocation ?? undefined);
  const activeGeoLabel = geolocationLabel(activeGeo);
  const activeLocale = (open ? live.emulation?.locale : undefined) ?? session.locale ?? undefined;
  const activeTimezone = (open ? live.emulation?.timezone : undefined) ?? session.timezone ?? undefined;
  const activeDisplay = (open ? live.display?.active : undefined) ?? session.activeDisplay ?? undefined;

  const control =
    may(session, "drive") && !session.recorder && me !== undefined ? (
      mine ? (
        <Button variant="outline" disabled={release.isPending} onClick={() => release.mutate(undefined)}>
          {release.isPending ? <Spinner /> : <Eye />} Release control
        </Button>
      ) : someoneElse && !may(session, "take_over") ? undefined : (
        <Button disabled={!watching || take.isPending} onClick={() => take.mutate(undefined)}>
          {take.isPending ? <Spinner /> : <Hand />} {someoneElse ? "Take over" : "Take control"}
        </Button>
      )
    ) : undefined;
  const recorderActions = session.recorder && may(session, "end") && (
    <>
      {may(session, "drive") && me !== undefined && !mine && (
        <Button variant="outline" disabled={!watching || take.isPending} onClick={() => take.mutate(undefined)}>
          <Hand /> {someoneElse ? "Take over" : "Take control"}
        </Button>
      )}
      <Button disabled={end.isPending || session.stopRequested} onClick={() => end.mutate(false)}>
        {end.isPending || session.stopRequested ? <Spinner /> : <Square />}
        Stop recording
      </Button>
    </>
  );
  const ended = !open && session.recording?.spec && (
    <>
      <Button variant="outline" asChild>
        <Link to="/$org/$project/sessions" params={{ org, project }} search={{ create: true, preset: "recording" }}>
          Record again
        </Link>
      </Button>
      <Button asChild>
        <Link to="/$org/$project/checks/new" params={{ org, project }} search={{ recording: session.id }}>
          <Save /> Use as check
        </Link>
      </Button>
    </>
  );
  const menu = (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="outline" size="icon" aria-label="More actions">
          <MoreHorizontal />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        {open && may(session, "end") && (
          <>
            <DropdownMenuLabel className="type-label text-faint">Extend by</DropdownMenuLabel>
            {EXTEND.map((option) => (
              <DropdownMenuItem key={option.seconds} onSelect={() => extend.mutate(option.seconds)}>
                <Clock /> {option.label}
              </DropdownMenuItem>
            ))}
            <DropdownMenuSeparator />
          </>
        )}
        {may(session, "save_state") && (
          <DropdownMenuItem onSelect={() => setSaving(true)}>
            <FileKey /> Save sign-in as browser file…
          </DropdownMenuItem>
        )}
        <DropdownMenuItem
          onSelect={() => void navigator.clipboard.writeText(session.id).then(() => toast.success("Session ID copied"))}
        >
          <Copy /> Copy ID
        </DropdownMenuItem>
        {open && may(session, "end") && (
          <>
            <DropdownMenuSeparator />
            {session.recorder && (
              <DropdownMenuItem variant="destructive" onSelect={() => setDiscarding(true)}>
                <Trash2 /> Discard recording…
              </DropdownMenuItem>
            )}
            {!session.recorder && (
              <DropdownMenuItem variant="destructive" onSelect={() => setEnding(true)}>
                <Square /> End session…
              </DropdownMenuItem>
            )}
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
  return (
    <>
      <PageHeader
        title={sessionTitle(session)}
        meta={[
          <span key="status" className="inline-flex items-baseline gap-1.5">
            <StatusBadge status={session.status} />
            {why && <span className="text-faint">{why}</span>}
          </span>,
          kindLabel(session),
          session.locationName,
          sessionLive && activeDisplay === "wayland" ? "Wayland" : undefined,
          open && (idleSoon || limitUntil !== undefined) ? (
            <span key="left" className="inline-flex items-center gap-1.5">
              {idleSoon && idleUntil !== undefined ? (
                <>
                  <span>
                    Idle in <Remaining until={idleUntil} />
                  </span>
                  {limitUntil !== undefined && (
                    <span className="text-faint">
                      (<Remaining until={limitUntil} /> max)
                    </span>
                  )}
                </>
              ) : limitUntil !== undefined ? (
                <span>
                  <Remaining until={limitUntil} /> max
                </span>
              ) : null}
            </span>
          ) : session.startedAt ? (
            <Elapsed key="duration" from={session.startedAt} to={session.endedAt} />
          ) : undefined,
          open ? clientsText(session) : undefined,
          drivenBy(session, me) && (
            <Badge key="control" variant="outline">
              {mine ? "You are in control" : `${drivenBy(session, me)} is in control`}
            </Badge>
          ),
          session.tunnel && (
            <Badge key="tunnel" variant="outline" className="gap-1.5">
              <StatusDot tone={tunnelDetail && tunnelDetail.agentsOnline === 0 ? "warn" : "ok"} />
              <span className="font-mono">{session.tunnel.name}</span>
            </Badge>
          ),
          activeDevice && (
            <Badge key="emulation-device" variant="outline">
              {activeDevice}
            </Badge>
          ),
          activeColorScheme && (
            <Badge key="emulation-scheme" variant="outline" className="capitalize">
              {activeColorScheme}
            </Badge>
          ),
          activeGeoLabel && (
            <Badge key="emulation-geo" variant="outline">
              {activeGeoLabel}
            </Badge>
          ),
          activeLocale && (
            <Badge key="emulation-locale" variant="outline" className="font-mono">
              {activeLocale}
            </Badge>
          ),
          activeTimezone && (
            <Badge key="emulation-tz" variant="outline" className="font-mono">
              {activeTimezone}
            </Badge>
          ),
        ]}
        actions={
          <>
            {open && (session.recorder ? recorderActions : control)}
            {!open && session.replay && (
              <ShareButton org={org} project={project} kind="session" objectId={session.id} />
            )}
            {ended}
            {menu}
          </>
        }
      />
      <ConfirmDialog
        open={ending}
        onOpenChange={setEnding}
        title="End this session?"
        description="Its browser closes and every client connected to it is let go. Its replay is kept."
        action="End session"
        onConfirm={() => end.mutateAsync(false)}
      />
      <ConfirmDialog
        open={discarding}
        onOpenChange={setDiscarding}
        title="Discard this recording?"
        description={`The ${live.steps.length} recorded steps are thrown away and the browser closes.`}
        action="Discard recording"
        onConfirm={() => end.mutateAsync(true)}
      />
      <SaveStateDialog org={org} project={project} session={session} open={saving} onOpenChange={setSaving} />
    </>
  );
}

function SaveStateDialog({
  org,
  project,
  session,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  session: BrowserSession;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const form = useAppForm({
    defaultValues: { name: "signed-in", replace: false },
    validators: {
      onSubmit: z.object({
        name: z.string().regex(/^[A-Za-z0-9._-]+$/, "Letters, digits, -, _ and ., such as signed-in"),
        replace: z.boolean(),
      }),
    },
    onSubmit: async ({ value }) => {
      const file = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/state", {
          params: { path: { org, project, id: session.id } },
          body: value,
        }),
      );
      toast.success(`Browser file ${file.name} saved`);
      onOpenChange(false);
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Save sign-in as browser file"
      description="The browser's cookies and local storage become one of the project's storage states, so a check starts signed in as this session is. Values are kept sealed."
      submitLabel="Save browser file"
      errorTitle="Sign-in not saved"
      form={form}
    >
      <form.AppField name="name">
        {(field) => <field.TextField label="Name" description="What a check's Starting state names it by." />}
      </form.AppField>
      <form.AppField name="replace">
        {(field) => <field.SwitchField label="Replace the file of that name, if the project has one" />}
      </form.AppField>
    </FormDialog>
  );
}

/** The one thing about the session that needs a look, if anything does. */
export function SessionCondition({
  org,
  project,
  session,
  me,
}: {
  org: string;
  project: string;
  session: BrowserSession;
  me: string | undefined;
}) {
  const { plans } = useServerMeta();
  const path = { params: { path: { org, project, id: session.id } } };
  const invalidates = [keys.sessions(org)];
  const keep = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/keepalive", path)),
    { invalidates, success: "Kept alive" },
  );
  const extend = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/extend", { ...path, body: { seconds: 900 } }),
      ),
    { invalidates, success: "Extended by 15 minutes" },
  );
  const request = session.humanRequest;
  const answer = useAction(
    (choice: "done" | "gave_up") =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/human/{request}/answer", {
          params: { path: { org, project, id: session.id, request: request?.id ?? "" } },
          body: { answer: choice },
        }),
      ),
    {
      invalidates,
      success: (answered) =>
        answered.answer === "done" ? "The agent was told it is done" : "The agent was told you gave up",
    },
  );
  if (request && isOpen(session)) {
    return (
      <InlineAlert
        tone="warn"
        title={`${request.requestedBy ?? "An agent"} is asking for a person`}
        action={
          may(session, "drive") && (
            <div className="flex gap-2">
              <Button size="sm" variant="outline" disabled={answer.isPending} onClick={() => answer.mutate("gave_up")}>
                Give up
              </Button>
              <Button size="sm" disabled={answer.isPending} onClick={() => answer.mutate("done")}>
                Done
              </Button>
            </div>
          )
        }
      >
        {request.instructions}
      </InlineAlert>
    );
  }
  if (session.status === "queued")
    return (
      <InlineAlert tone="info" title={`Waiting for a runner at ${session.locationName}`}>
        A session is wanted now or not at all: one no runner takes within 30 seconds ends.
      </InlineAlert>
    );
  if (session.status === "starting")
    return <InlineAlert tone="info" title={`Starting a browser at ${session.locationName}`} />;
  if (session.status === "live") {
    const ends = session.endsAt ? Date.parse(session.endsAt) - Date.now() : Infinity;
    const idle = session.idleAt !== null && session.idleAt !== undefined && session.idleAt === session.endsAt;
    if (ends < 3 * 60_000 && may(session, "end")) {
      return (
        <InlineAlert
          tone="warn"
          title={
            <>
              Ends in <Remaining until={Date.parse(session.endsAt ?? "")} />
              {idle ? ": idle timeout" : ": max time limit"}
            </>
          }
          action={
            idle ? (
              <Button size="sm" variant="outline" disabled={keep.isPending} onClick={() => keep.mutate(undefined)}>
                Keep alive
              </Button>
            ) : (
              <Button size="sm" variant="outline" disabled={extend.isPending} onClick={() => extend.mutate(undefined)}>
                Extend 15 minutes
              </Button>
            )
          }
        >
          {idle
            ? "A session ends once it has gone unused for its idle timeout. Watching does not count; a client or your input does."
            : plans
              ? "Extend it within your plan's longest session."
              : "Extend it within the maximum allowed session length."}
        </InlineAlert>
      );
    }
    if ((session.clients.mcp ?? 0) > 0 || (session.kind === "mcp" && session.startedBy.via === "mcp"))
      return <InlineAlert tone="info" title="An agent is driving through MCP" />;
    if ((session.clients.cdp ?? 0) > 0) return <InlineAlert tone="info" title="A client is driving through CDP" />;
    if (session.driver && session.driver.userId !== me)
      return <InlineAlert tone="info" title={`${session.driver.name} is in control`} />;
    if (!may(session, "drive"))
      return (
        <InlineAlert tone="neutral" title="Watching">
          Only {session.startedBy.userName ?? "whoever started it"} or a project admin can drive this session.
        </InlineAlert>
      );
    return null;
  }
  if (session.status === "no_runner")
    return (
      <InlineAlert
        tone="warn"
        title={`No runner at ${session.locationName} took it`}
        action={
          <Button size="sm" variant="outline" asChild>
            <Link to="/$org/locations/$locationId" params={{ org, locationId: session.locationId }}>
              View location
            </Link>
          </Button>
        }
      >
        {session.error ?? "Check that the location has a runner online with a browser free."}
      </InlineAlert>
    );
  if (session.status === "failed")
    return (
      <InlineAlert
        tone="bad"
        title={session.endedReason === "runner_lost" ? "The runner stopped responding" : "The session failed"}
      >
        {session.endedReason === "runner_lost"
          ? `The runner at ${session.locationName} went quiet, so the session ended and its browser is gone.`
          : (session.error ?? "The browser could not be started.")}
      </InlineAlert>
    );
  if (session.status === "ended" || session.status === "cancelled") {
    const why = endedWhy(session);
    const what = session.recorder ? "Recording" : "Session";
    return (
      <InlineAlert
        tone="neutral"
        title={
          session.status === "cancelled"
            ? `${what} cancelled`
            : session.recorder && session.recording?.spec
              ? "Recording finished"
              : `${what} ended`
        }
      >
        {[
          why && `${why.charAt(0).toUpperCase()}${why.slice(1)}.`,
          session.replay ? "Its replay, console and network are kept for 30 days." : undefined,
          session.agentRun ? "It was the browser of a run of the ferricheck agent." : undefined,
        ]
          .filter(Boolean)
          .join(" ") || undefined}
      </InlineAlert>
    );
  }
  if (session.agentRun)
    return (
      <InlineAlert
        tone="neutral"
        title="The ferricheck agent is working in this browser"
        action={
          <Button size="sm" variant="outline" asChild>
            <Link to="/$org/$project/agent-runs/$runId" params={{ org, project, runId: session.agentRun.id }}>
              View the run
            </Link>
          </Button>
        }
      >
        {session.agentRun.goal ?? "It is working an incident."}
      </InlineAlert>
    );
  return null;
}

const EVENT: Record<string, (item: { actor?: string | null; data: Record<string, unknown> }) => string> = {
  opened: (item) => `${item.actor ?? "Someone"} opened it`,
  started: () => "Its browser started",
  control_taken: (item) => `${item.actor} took control`,
  control_taken_over: (item) => `${item.actor} took control from ${String(item.data.from ?? "someone")}`,
  control_released: (item) =>
    `${item.actor} ${item.data.how === "left" ? "left, letting go of control" : "released control"}`,
  extended: (item) => `${item.actor} extended it by ${ms(Number(item.data.seconds) * 1000)}`,
  state_saved: (item) => `${item.actor} saved its sign-in as ${String(item.data.browserFile)}`,
  person_asked: (item) => `${item.actor ?? "An agent"} asked for a person`,
  person_answered: (item) => `${item.actor} answered ${item.data.answer === "done" ? "Done" : "Give up"}`,
  ended: (item) => (item.actor ? `${item.actor} ended it` : "It ended"),
  secret_kept: (item) => `${item.actor} kept a typed value out of the spec as ${String(item.data.name)}`,
  profile_saved: () => "Its sign-in was written back to its profile",
  profile_not_saved: (item) => `Its profile kept what it held before: ${String(item.data.error)}`,
  tunnel_changed: (item) =>
    item.data.tunnelName
      ? `${item.actor ?? "Someone"} routed the session through tunnel ${String(item.data.tunnelName)}`
      : `${item.actor ?? "Someone"} disconnected its tunnel`,
};

/** What happened to the session, beside its pages. */
function SessionTimeline({ org, project, session }: { org: string; project: string; session: BrowserSession }) {
  const timeline = useQuery(sessionTimelineQuery(org, project, session.id));
  const items = (timeline.data?.items ?? []).filter((item) => EVENT[item.kind]);
  if (items.length === 0) return null;
  return (
    <Section id="timeline" title="Timeline">
      <Panel>
        <ol className="divide-y">
          {items.map((item, i) => (
            <li key={i} className="flex items-baseline justify-between gap-3 px-4 py-2">
              <span className="min-w-0">{EVENT[item.kind]?.({ actor: item.actor, data: item.data })}</span>
              <Timestamp iso={item.at} className="shrink-0 type-meta text-faint" />
            </li>
          ))}
        </ol>
      </Panel>
    </Section>
  );
}

/** Who, where and how long, beside the session's tabs. */
export function SessionRail({ org, project, session }: { org: string; project: string; session: BrowserSession }) {
  const live = useOptionalLive();
  const labels = Object.entries(session.labels);
  const { data: tunnelDetail } = useQuery({
    ...tunnelQuery(org, project, session.tunnel?.id ?? ""),
    enabled: Boolean(session.tunnel),
  });
  return (
    <>
      <Section id="details" title="Details">
        <Panel className="p-3.5">
          <KeyValue
            className="gap-y-2.5"
            items={[
              { label: "Started by", value: startedBy(session) },
              { label: "Location", value: session.locationName },
              { label: "Display", value: displayLabel(session, live?.display?.active, isOpen(session)) },
              ...(session.tunnel
                ? [
                    {
                      label: "Tunnel",
                      value: (
                        <span className="inline-flex flex-wrap items-center gap-2">
                          <Link
                            to="/$org/$project/tunnels/$tunnelId"
                            params={{ org, project, tunnelId: session.tunnel.id }}
                            className="font-mono type-meta text-link hover:underline"
                          >
                            {session.tunnel.name}
                          </Link>
                          {tunnelDetail && (
                            <StatusBadge
                              status={tunnelDetail.agentsOnline > 0 ? "online" : "offline"}
                              tone={tunnelDetail.agentsOnline > 0 ? "ok" : "warn"}
                              label={tunnelDetail.agentsOnline > 0 ? "Online" : "Offline"}
                              className="type-meta"
                            />
                          )}
                        </span>
                      ),
                    },
                  ]
                : []),
              ...(session.url
                ? [{ label: "Opened on", value: <span className="font-mono type-meta break-all">{session.url}</span> }]
                : []),
              ...(session.device ? [{ label: "Device", value: session.device }] : []),
              ...(session.colorScheme
                ? [{ label: "Color scheme", value: session.colorScheme === "dark" ? "Dark" : "Light" }]
                : []),
              ...(session.locale
                ? [{ label: "Locale", value: <span className="font-mono type-meta">{session.locale}</span> }]
                : []),
              ...(session.timezone
                ? [{ label: "Time zone", value: <span className="font-mono type-meta">{session.timezone}</span> }]
                : []),
              ...(session.geolocation
                ? [
                    {
                      label: "Geolocation",
                      value: (
                        <span className="font-mono type-meta tabular-nums">
                          {geolocationLabel(session.geolocation)} ({session.geolocation.latitude.toFixed(4)},{" "}
                          {session.geolocation.longitude.toFixed(4)})
                        </span>
                      ),
                    },
                  ]
                : []),
              ...(session.browserFile ? [{ label: "Started from", value: session.browserFile }] : []),
              ...(session.profile
                ? [
                    {
                      label: "Profile",
                      value: session.profile.readOnly ? `${session.profile.name}, read only` : session.profile.name,
                    },
                  ]
                : []),
              ...(session.proxy
                ? [
                    {
                      label: "Proxy",
                      value: <span className="font-mono type-meta break-all">{session.proxy.server}</span>,
                    },
                  ]
                : []),
              ...(session.extraHeaders && session.extraHeaders.length > 0
                ? [
                    {
                      label: "Extra headers",
                      value: (
                        <span className="flex flex-wrap gap-1">
                          {session.extraHeaders.map((header, index) => (
                            <Badge key={`${header.name}-${index}`} variant="outline" className="font-mono">
                              {header.name}
                            </Badge>
                          ))}
                        </span>
                      ),
                    },
                  ]
                : []),
              { label: "Time limit", value: ms(session.maxSeconds * 1000) },
              { label: "Idle timeout", value: ms(session.idleSeconds * 1000) },
              ...(session.startedAt
                ? [{ label: "Started", value: <Timestamp iso={session.startedAt} absolute /> }]
                : []),
              ...(session.endedAt ? [{ label: "Ended", value: <Timestamp iso={session.endedAt} absolute /> }] : []),
              { label: "Replay", value: replayKept(session) },
              ...(labels.length > 0
                ? [
                    {
                      label: "Labels",
                      value: (
                        <span className="flex flex-wrap gap-1">
                          {labels.map(([key, value]) => (
                            <Badge key={key} variant="outline" className="font-mono">
                              {key}={value}
                            </Badge>
                          ))}
                        </span>
                      ),
                    },
                  ]
                : []),
              {
                label: "Session ID",
                value: <span className="font-mono text-[11px] text-muted-foreground break-all">{session.id}</span>,
              },
            ]}
          />
        </Panel>
      </Section>
      <SessionTimeline org={org} project={project} session={session} />
    </>
  );
}

/** What the rail says of the replay: kept, being kept, or none. */
function replayKept(session: BrowserSession): string {
  if (!session.record) return "Not kept";
  if (isOpen(session)) return "Kept for 30 days once it ends";
  return session.replay ? "Kept for 30 days" : "None kept";
}
