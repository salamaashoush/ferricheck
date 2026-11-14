import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { CircleCheck, CircleX, Compass, PenLine, Play, RotateCcw, Save } from "lucide-react";
import { api, sentence, unwrap } from "#/api/client";
import { browserSessionQuery, draftQuery, keys, meQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { Disclosure } from "#/components/app/disclosure";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { LiveSession, SessionReplay, SessionScreen } from "#/components/app/session/live";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timeline } from "#/components/app/timeline";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ms } from "#/lib/format";
import { isOpen } from "#/lib/browser-sessions";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/drafts/$draftId")({
  loader: async ({ context, params, location }) => {
    const draft = await inProject(context, location, params, { kind: "draft", id: params.draftId }, () =>
      context.queryClient.ensureQueryData(draftQuery(params.org, params.project, params.draftId)),
    );
    return { crumb: draft.goal };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: DraftDetail,
});

const STEP: Record<string, { icon: typeof Compass; text: string; tone?: Tone }> = {
  explore: { icon: Compass, text: "Opening the page" },
  explored: { icon: Compass, text: "Read the page" },
  wrote: { icon: PenLine, text: "Wrote a script", tone: "info" },
  failed: { icon: CircleX, text: "The script failed", tone: "bad" },
  passed: { icon: CircleCheck, text: "The script passed", tone: "ok" },
};

/** Why a draft stopped short of a passing script: the alert's title and the step's. */
const STOPPED: Record<string, string> = {
  attempts: "Out of attempts",
  impossible: "The goal cannot be checked on this site",
  repeated: "The model found no fix",
};

const SETTLED = new Set(["ready", "failed"]);

type Step = { step: string; at: string; error?: string; durationMs?: number; summary?: string; reason?: string };

/**
 * A failure as a sentence. The runner passes its own errors through as
 * JSON ("could not open the page: {"kind":"runtime","message":...}");
 * the message inside is what a person can act on. A failed script's error
 * is the test's whole report, whose first line names the failing step.
 */
function readable(raw: string): string {
  const error = raw.trim().split("\n")[0] ?? raw;
  const start = error.indexOf("{");
  if (start >= 0) {
    try {
      const inner = JSON.parse(error.slice(start)) as { message?: unknown };
      if (typeof inner.message === "string") return sentence(`${error.slice(0, start).trim()} ${inner.message}`);
    } catch {
      // Not JSON after all; show it as written.
    }
  }
  return sentence(error);
}

function DraftDetail() {
  const { org, project, draftId } = Route.useParams();
  // Live events refresh this; polling covers a dropped event stream.
  const { data: draft } = useSuspenseQuery({
    ...draftQuery(org, project, draftId),
    refetchInterval: (query) => (query.state.data && SETTLED.has(query.state.data.status) ? false : 3000),
  });
  const steps = (draft.transcript as Step[]) ?? [];
  const working = !SETTLED.has(draft.status);
  const last = steps.at(-1);
  const stopped = last?.step === "stopped" ? last.reason : undefined;
  const failedTitle =
    stopped === "attempts"
      ? `No passing script after ${draft.attempts} attempts`
      : stopped && STOPPED[stopped]
        ? STOPPED[stopped]
        : draft.attempts > 0
          ? "The draft stopped"
          : "The draft could not start";
  const retry = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/drafts/{id}/retry", {
          params: { path: { org, project, id: draftId } },
        }),
      ),
    { invalidates: [keys.drafts(org)] },
  );
  const retryButton = (
    <Button onClick={() => retry.mutate(undefined)} disabled={retry.isPending}>
      {retry.isPending ? <Spinner /> : <RotateCcw />}
      Try again
    </Button>
  );
  const meta = [
    <StatusBadge key="status" status={draft.status} />,
    <span key="url" className="min-w-0 font-mono type-meta break-all">
      {draft.url}
    </span>,
    draft.attempts > 0 ? `Attempt ${draft.attempts} of 3` : undefined,
  ];
  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={draft.status} className="size-2.5" />}
        title={draft.goal}
        meta={meta}
        actions={
          draft.status === "ready" ? (
            <Button asChild>
              <Link to="/$org/$project/checks/new" params={{ org, project }} search={{ draft: draft.id }}>
                <Save /> Save as check
              </Link>
            </Button>
          ) : (
            draft.status === "failed" && retryButton
          )
        }
      />
      {draft.status === "failed" && (
        <InlineAlert tone="bad" title={failedTitle} className="mb-8">
          {draft.error && <span className="break-words">{readable(draft.error)}</span>}
          <p className="mt-1 text-muted-foreground">
            Try again to explore the page afresh and write a new script, with three more attempts.
          </p>
        </InlineAlert>
      )}
      {draft.sessionId && <DraftBrowser org={org} project={project} sessionId={draft.sessionId} />}
      {(draft.script || working) && (
        <Section id="script" title="Script">
          {draft.script ? (
            <CodeBlock code={draft.script} language="typescript" label="Copy script" />
          ) : (
            <Panel>
              <EmptyState
                icon={PenLine}
                title="Writing the script"
                description="It appears here once the model has read the page and written a test."
              />
            </Panel>
          )}
        </Section>
      )}
      <Section id="progress" title="Progress">
        <>
          <Timeline
            label="Progress"
            events={steps.map((step, index) => {
              const known =
                step.step === "explore" && index > 0
                  ? { icon: RotateCcw, text: "Started again", tone: undefined }
                  : step.step === "stopped"
                    ? { icon: CircleX, text: STOPPED[step.reason ?? ""] ?? "Stopped", tone: "bad" as Tone }
                    : (STEP[step.step] ?? { icon: Play, text: step.step });
              return {
                id: String(index),
                icon: known.icon,
                tone: known.tone,
                at: step.at,
                title: (
                  <>
                    {known.text}
                    {step.durationMs != null && (
                      <span className="text-muted-foreground"> in {ms(step.durationMs)}</span>
                    )}
                  </>
                ),
                body:
                  step.step === "stopped" && step.error ? (
                    <p className="type-prose break-words">{step.error}</p>
                  ) : step.error ? (
                    <div className="flex flex-col gap-1.5">
                      <p className="type-prose break-words">{readable(step.error)}</p>
                      <Disclosure label="Raw error">
                        <CodeBlock code={step.error} wrap label="Copy error" />
                      </Disclosure>
                    </div>
                  ) : step.summary ? (
                    <p className="type-prose break-words text-muted-foreground">{step.summary}</p>
                  ) : undefined,
              };
            })}
          />
          {working && (
            <p className="mt-4 flex items-center gap-2 text-muted-foreground">
              <Spinner />
              {draft.status === "writing"
                ? draft.attempts > 0
                  ? "Writing it again from how it failed…"
                  : "Writing the script…"
                : draft.status === "trying"
                  ? "Running the script…"
                  : "Exploring…"}
            </p>
          )}
        </>
      </Section>
    </Page>
  );
}

/**
 * The browser session the draft explored its page in: live while it looks,
 * its replay once it has read the page.
 */
function DraftBrowser({ org, project, sessionId }: { org: string; project: string; sessionId: string }) {
  const session = useQuery({
    ...browserSessionQuery(org, project, sessionId),
    refetchInterval: (query) => (query.state.data && isOpen(query.state.data) ? 3000 : false),
  }).data;
  const me = useQuery(meQuery).data?.user.id;
  if (!session) return null;
  return (
    <Section
      id="browser"
      title="Browser"
      description={
        isOpen(session)
          ? "The page as the draft's browser sees it now."
          : "What the draft's browser showed while it read the page."
      }
      actions={
        <Button variant="outline" size="sm" asChild>
          <Link to="/$org/$project/sessions/$sessionId" params={{ org, project, sessionId }}>
            Open session
          </Link>
        </Button>
      }
    >
      {isOpen(session) ? (
        <LiveSession org={org} project={project} session={session}>
          <SessionScreen session={session} me={me} />
        </LiveSession>
      ) : (
        <SessionReplay org={org} project={project} session={session} />
      )}
    </Section>
  );
}
