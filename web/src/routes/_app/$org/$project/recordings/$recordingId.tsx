import { Link, createFileRoute } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useCallback, useRef } from "react";
import { CircleDot, Save, Square, X } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, locationNamesQuery, recordingQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { ConfirmDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { KeyValue } from "#/components/app/key-value";
import { MODE_HINT, RecorderControls, StepList } from "#/components/app/recorder/panel";
import { Screen } from "#/components/app/recorder/screen";
import type { ScreenHandle } from "#/components/app/recorder/screen";
import { useRecorderSocket } from "#/components/app/recorder/socket";
import type { Connection } from "#/components/app/recorder/socket";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Elapsed, Remaining, Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { useAction } from "#/hooks/use-action";
import { count, ms } from "#/lib/format";
import { inProject } from "#/lib/moved";

type Recording = Schemas["Recording"];

const ACTIVE = new Set(["queued", "starting", "recording"]);

function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

export const Route = createFileRoute("/_app/$org/$project/recordings/$recordingId")({
  loader: async ({ context, params, location }) => {
    const [recording] = await Promise.all([
      inProject(context, location, params, { kind: "recording", id: params.recordingId }, () =>
        context.queryClient.ensureQueryData(recordingQuery(params.org, params.project, params.recordingId)),
      ),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
    ]);
    return { crumb: `Recording on ${host(recording.url)}` };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Recording"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: RecordingPage,
});

/** What the person waits on before the page appears, or while it is away. */
function waiting(recording: Recording, connection: Connection, location: string): string | undefined {
  if (recording.stopRequested) return "Writing the spec from what you recorded…";
  if (recording.status === "queued") return `Waiting for a runner at ${location} to take the recording…`;
  if (recording.status === "starting") return `Starting a browser at ${location}…`;
  if (connection === "reconnecting") return "The connection dropped; reconnecting…";
  if (connection !== "live") return "Connecting to the browser…";
  return undefined;
}

/** Why it ended, in a sentence. */
function ending(recording: Recording, location: string): { tone: Tone; title: string; detail?: string } {
  const minutes = (seconds: number) => ms(seconds * 1000);
  switch (recording.endedReason) {
    case "stopped":
      return { tone: "ok", title: "Recording finished", detail: "Review the spec, then save it as a check." };
    case "time_limit":
      return {
        tone: "ok",
        title: "Recording reached its time limit",
        detail: `Recordings stop after ${minutes(recording.maxSeconds)}; what was recorded until then is kept.`,
      };
    case "idle":
      return {
        tone: "ok",
        title: "Recording stopped while idle",
        detail: `Nothing was done on the page for ${minutes(recording.idleSeconds)}; what was recorded is kept.`,
      };
    case "cancelled":
      return { tone: "neutral", title: "Recording discarded", detail: "Nothing was kept." };
    case "runner_lost":
      return {
        tone: "bad",
        title: "The runner stopped responding",
        detail: `The runner at ${location} went quiet during the recording, so nothing was kept. Record again to start over.`,
      };
    case "no_runner":
      return {
        tone: "bad",
        title: "No runner took the recording",
        detail: recording.error ?? `Check that ${location} has a runner online.`,
      };
    default:
      return {
        tone: "bad",
        title: "The recording failed",
        detail: recording.error ?? "The browser could not be started.",
      };
  }
}

function RecordingPage() {
  const { org, project, recordingId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: recording } = useSuspenseQuery({
    ...recordingQuery(org, project, recordingId),
    // Live events refresh this; polling covers a dropped event stream.
    refetchInterval: (query) => (query.state.data && ACTIVE.has(query.state.data.status) ? 3000 : false),
  });
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const location = locations.find((l) => l.id === recording.locationId)?.name ?? "the location";
  const active = ACTIVE.has(recording.status);
  const screen = useRef<ScreenHandle>(null);
  const onFrame = useCallback((message: ArrayBuffer) => screen.current?.frame(message), []);
  const refresh = useCallback(
    () => void queryClient.invalidateQueries({ queryKey: keys.recordings(org) }),
    [queryClient, org],
  );
  const live = useRecorderSocket({ org, project, id: recordingId, active, onFrame, onEnded: refresh });
  const path = { params: { path: { org, project, id: recordingId } } };
  const stop = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/recordings/{id}/stop", path)), {
    invalidates: [keys.recordings(org)],
  });
  const cancel = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/recordings/{id}/cancel", path)),
    {
      invalidates: [keys.recordings(org)],
    },
  );

  const pause = waiting(recording, live.connection, location);
  const canDrive = recording.drivable && active && !recording.stopRequested && live.connection === "live";
  // The opening navigation is recorded on its own; only steps after it are the person's work.
  const worked = live.steps.length > 1;
  const discardButton = (
    <Button variant="outline" disabled={cancel.isPending} onClick={worked ? undefined : () => cancel.mutate(undefined)}>
      {cancel.isPending ? <Spinner /> : <X />}
      Discard
    </Button>
  );
  const actions = !recording.drivable ? undefined : active ? (
    <>
      {worked ? (
        <ConfirmDialog
          title="Discard this recording?"
          description={`The ${live.steps.length} recorded steps are thrown away and the browser closes.`}
          action="Discard recording"
          onConfirm={() => cancel.mutate(undefined)}
        >
          {discardButton}
        </ConfirmDialog>
      ) : (
        discardButton
      )}
      <Button onClick={() => stop.mutate(undefined)} disabled={stop.isPending || recording.stopRequested}>
        {stop.isPending || recording.stopRequested ? <Spinner /> : <Square />}
        Stop recording
      </Button>
    </>
  ) : recording.status === "finished" && recording.spec ? (
    <>
      <Button variant="outline" asChild>
        <Link to="/$org/$project/recordings" params={{ org, project }} search={{ create: true }}>
          <CircleDot /> Record again
        </Link>
      </Button>
      <Button asChild>
        <Link to="/$org/$project/checks/new" params={{ org, project }} search={{ recording: recording.id }}>
          <Save /> Use as check
        </Link>
      </Button>
    </>
  ) : (
    <Button asChild>
      <Link to="/$org/$project/recordings" params={{ org, project }} search={{ create: true }}>
        <CircleDot /> Record again
      </Link>
    </Button>
  );
  const until = recording.startedAt ? Date.parse(recording.startedAt) + recording.maxSeconds * 1000 : undefined;

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={recording.status} className="size-2.5" />}
        title={`Recording on ${host(recording.url)}`}
        meta={[
          <StatusBadge key="status" status={recording.status} />,
          <span key="url" className="font-mono type-meta break-all">
            {recording.url}
          </span>,
          location,
          recording.device,
          active && recording.status === "recording" && until !== undefined && (
            <span key="left">
              <Remaining until={until} /> left
            </span>
          ),
        ]}
        actions={actions}
      />

      {active ? (
        <DetailLayout>
          <DetailMain>
            <Screen
              ref={screen}
              send={live.send}
              enabled={canDrive}
              label={`The page at ${host(recording.url)}. Click to focus, then use the mouse and keyboard as on the site.`}
              placeholder={pause ?? "Waiting for the first frame…"}
            />
            {/* Below the page, never above it: a line appearing there would move the page under the pointer. */}
            <div className="mt-3 flex flex-col gap-3">
              {live.notice && (
                <InlineAlert tone="warn" title="The browser could not do that">
                  {live.notice}
                </InlineAlert>
              )}
              {canDrive && MODE_HINT[live.mode] ? (
                <InlineAlert tone="info" title={MODE_HINT[live.mode]} />
              ) : (
                <p className="type-meta text-faint">
                  {pause ?? "Click the page to focus it; typing, scrolling and shortcuts go to the page."}
                </p>
              )}
            </div>
          </DetailMain>
          <DetailRail label="Recorder">
            <Section title="Recorder">
              <RecorderControls mode={live.mode} send={live.send} disabled={!canDrive} />
            </Section>
            <Section title="Steps" description={`${live.steps.length} recorded`}>
              <StepList steps={live.steps} />
            </Section>
          </DetailRail>
        </DetailLayout>
      ) : (
        <Ended recording={recording} location={location} />
      )}
    </Page>
  );
}

function Ended({ recording, location }: { recording: Recording; location: string }) {
  const { tone, title, detail } = ending(recording, location);
  return (
    <DetailLayout>
      <DetailMain>
        <InlineAlert tone={tone} title={title}>
          {detail}
        </InlineAlert>
        {recording.spec && (
          <Section
            id="spec"
            title="Spec"
            description={`${recording.actions.length} recorded actions, as a test ferridriver runs unchanged.`}
          >
            <CodeBlock code={recording.spec} language="typescript" label="Copy spec" />
          </Section>
        )}
      </DetailMain>
      <DetailRail>
        <Section id="details" title="Details">
          <Panel className="p-4">
            <KeyValue
              items={[
                { label: "Location", value: location },
                ...(recording.device ? [{ label: "Device", value: recording.device }] : []),
                {
                  label: "Start URL",
                  value: <span className="font-mono type-meta break-all">{recording.url}</span>,
                },
                { label: "Created", value: <Timestamp iso={recording.createdAt} absolute /> },
                ...(recording.startedAt && recording.endedAt
                  ? [{ label: "Length", value: <Elapsed from={recording.startedAt} to={recording.endedAt} /> }]
                  : []),
                { label: "Actions recorded", value: count(recording.actions.length) },
              ]}
            />
          </Panel>
        </Section>
      </DetailRail>
    </DetailLayout>
  );
}
