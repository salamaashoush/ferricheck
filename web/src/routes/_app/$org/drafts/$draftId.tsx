import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CircleCheck, CircleX, Compass, PenLine, Play, RotateCcw, Save } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { draftQuery, keys } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timeline } from "#/components/app/timeline";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ms } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/drafts/$draftId")({
  loader: async ({ context, params }) => {
    const draft = await context.queryClient.ensureQueryData(draftQuery(params.org, params.draftId));
    return { crumb: draft.goal.length > 48 ? `${draft.goal.slice(0, 47)}…` : draft.goal };
  },
  head: () => ({ meta: [{ title: "AI draft · ferricheck" }] }),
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

const SETTLED = new Set(["ready", "failed"]);

type Step = { step: string; at: string; error?: string; durationMs?: number };

function DraftDetail() {
  const { org, draftId } = Route.useParams();
  // Live events refresh this; polling covers a dropped event stream.
  const { data: draft } = useSuspenseQuery({
    ...draftQuery(org, draftId),
    refetchInterval: (query) => (query.state.data && SETTLED.has(query.state.data.status) ? false : 3000),
  });
  const steps = (draft.transcript as Step[]) ?? [];
  const working = !SETTLED.has(draft.status);
  const retry = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/drafts/{id}/retry", { params: { path: { org, id: draftId } } })),
    { invalidates: [keys.drafts(org)] },
  );
  const retryButton = (
    <Button onClick={() => retry.mutate(undefined)} disabled={retry.isPending}>
      {retry.isPending ? <Spinner /> : <RotateCcw />}
      Try again
    </Button>
  );
  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={draft.status} className="size-2.5" />}
        title={draft.goal}
        meta={[
          <StatusBadge key="status" status={draft.status} />,
          <span key="url" className="font-mono type-meta break-all">
            {draft.url}
          </span>,
          `Attempt ${draft.attempts} of 3`,
        ]}
        actions={
          draft.status === "ready" ? (
            <Button asChild>
              <Link to="/$org/checks/new" params={{ org }} search={{ draft: draft.id }}>
                <Save /> Save as check
              </Link>
            </Button>
          ) : (
            draft.status === "failed" && retryButton
          )
        }
      />
      {draft.status === "failed" && (
        <InlineAlert
          tone="bad"
          title={
            draft.attempts > 0 ? `No passing script after ${draft.attempts} attempts` : "The draft could not start"
          }
          className="mb-6"
        >
          <span className="whitespace-pre-wrap">{draft.error}</span>
          <p className="mt-1 text-muted-foreground">
            Try again to explore the page afresh and write a new script, with three more attempts.
          </p>
        </InlineAlert>
      )}
      <DetailLayout>
        <DetailMain>
          <Section id="script" title="Script">
            {draft.script ? (
              <CodeBlock code={draft.script} language="typescript" label="Copy script" />
            ) : (
              <Panel>
                <EmptyState
                  icon={PenLine}
                  title={working ? "Writing the script" : "No script"}
                  description={
                    working
                      ? "It appears here once the model has read the page and written a test."
                      : "The model did not produce a script for this goal."
                  }
                />
              </Panel>
            )}
          </Section>
        </DetailMain>
        <DetailRail label="Progress">
          <Section id="progress" title="Progress">
            <Panel className="p-4">
              <Timeline
                label="Progress"
                events={steps.map((step, index) => {
                  const known =
                    step.step === "explore" && index > 0
                      ? { icon: RotateCcw, text: "Started again", tone: undefined }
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
                    body: step.error ? (
                      <p className="max-h-32 overflow-auto font-mono type-meta whitespace-pre-wrap text-bad-foreground">
                        {step.error}
                      </p>
                    ) : undefined,
                  };
                })}
              />
              {working && (
                <p className="mt-4 flex items-center gap-2 text-muted-foreground">
                  <Spinner />
                  {draft.status === "writing"
                    ? "Writing…"
                    : draft.status === "trying"
                      ? "Running the script…"
                      : "Exploring…"}
                </p>
              )}
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}
