import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CircleCheck, CircleX, Compass, PenLine, Play, Save } from "lucide-react";
import { draftQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timeline } from "#/components/app/timeline";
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
          draft.status === "ready" && (
            <Button asChild>
              <Link to="/$org/checks/new" params={{ org }} search={{ draft: draft.id }}>
                <Save /> Save as check
              </Link>
            </Button>
          )
        }
      />
      {draft.status === "failed" && (
        <InlineAlert tone="bad" title={`No passing script after ${draft.attempts} attempts`} className="mb-6">
          <span className="whitespace-pre-wrap">{draft.error}</span>
        </InlineAlert>
      )}
      <div className="grid grid-cols-1 gap-x-10 gap-y-8 lg:grid-cols-[minmax(0,1fr)_300px]">
        <div className="min-w-0">
          <Section id="script" title="Script">
            {draft.script ? (
              <CodeBlock code={draft.script} label="Copy script" />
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
        </div>
        <aside aria-label="Progress" className="min-w-0">
          <Section id="progress" title="Progress">
            <Panel className="p-4">
              <Timeline
                label="Progress"
                events={steps.map((step, index) => {
                  const known = STEP[step.step] ?? { icon: Play, text: step.step };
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
        </aside>
      </div>
    </Page>
  );
}
