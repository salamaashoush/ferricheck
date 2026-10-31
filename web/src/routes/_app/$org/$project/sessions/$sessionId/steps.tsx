import { createFileRoute, notFound } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { browserSessionQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { Panel, Section } from "#/components/app/page";
import { StepList } from "#/components/app/recorder/panel";
import { useLive } from "#/components/app/session/live";
import { isOpen } from "#/lib/browser-sessions";

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/steps")({
  loader: async ({ context, params }) => {
    const session = await context.queryClient.ensureQueryData(
      browserSessionQuery(params.org, params.project, params.sessionId),
    );
    if (!session.recorder) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Session", "Steps") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: StepsTab,
});

/** What the recorder wrote: the steps as they come while it records, the check's script once it ended. */
function StepsTab() {
  const { org, project, sessionId } = Route.useParams();
  const { data: session } = useSuspenseQuery(browserSessionQuery(org, project, sessionId));
  const live = useLive();
  if (isOpen(session)) {
    return (
      <>
        <PanelToolbar description="Each click, entry and assertion in the live view becomes a step of the check." />
        <StepList steps={live.steps} />
      </>
    );
  }
  const spec = session.recording?.spec;
  return (
    <>
      <PanelToolbar description="The script the recording wrote, the steps alone: a check made from it starts here." />
      {spec ? (
        <Section id="spec" title="Spec">
          <CodeBlock code={spec} language="typescript" label="Copy spec" />
        </Section>
      ) : (
        <Panel>
          <EmptyState
            variant="inline"
            title="Nothing was recorded."
            description="The recording was discarded, or ended before it wrote a step."
          />
        </Panel>
      )}
    </>
  );
}
