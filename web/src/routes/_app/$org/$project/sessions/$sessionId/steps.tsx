import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import { browserSessionQuery, keys, meQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { Panel, Section } from "#/components/app/page";
import { LiveSteps } from "#/components/app/recorder/panel";
import {
  KeptSecrets,
  TreatAsSecretButton,
  TreatAsSecretDialog,
  fieldOf,
  typesAValue,
} from "#/components/app/recorder/secrets";
import { useLive } from "#/components/app/session/live";
import { useAction } from "#/hooks/use-action";
import { isOpen, may } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/steps")({
  loader: async ({ context, params }) => {
    const session = await context.queryClient.ensureQueryData(
      browserSessionQuery(params.org, params.project, params.sessionId),
    );
    if (!session.recorder) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Steps") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: StepsTab,
});

/** What the recorder wrote: the steps as they come while it records, the check's script once it ended. */
function StepsTab() {
  const { org, project, sessionId } = Route.useParams();
  const { data: session } = useSuspenseQuery(browserSessionQuery(org, project, sessionId));
  const me = useQuery(meQuery).data?.user.id;
  const live = useLive();
  if (isOpen(session)) {
    const driving = session.driver?.userId !== undefined && session.driver.userId === me;
    return (
      <>
        <PanelToolbar description="Each click, entry and assertion in the live view becomes a step of the check. A value typed into a password field is read from process.env instead." />
        <LiveSteps steps={live.steps} send={live.send} driving={driving && live.connection === "live"} />
      </>
    );
  }
  const spec = session.recording?.spec;
  const secrets = session.recording?.secrets ?? [];
  return (
    <>
      <PanelToolbar description="The script the recording wrote, the steps alone: a check made from it starts here." />
      {spec ? (
        <>
          {secrets.length > 0 && (
            <Section
              id="secrets"
              title="Kept out of the spec"
              description="Typed into secret fields, so the spec reads them from process.env. Use as check saves each as a secret or maps it to one."
            >
              <KeptSecrets secrets={secrets} />
            </Section>
          )}
          {may(session, "edit_recording") && <TypedValues org={org} project={project} session={session} />}
          <Section id="spec" title="Spec">
            <CodeBlock code={spec} language="typescript" label="Copy spec" />
          </Section>
        </>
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

/** The values the recording's steps typed in clear, each of which can still be made a secret. */
function TypedValues({ org, project, session }: { org: string; project: string; session: BrowserSession }) {
  const [step, setStep] = useState<number>();
  const actions = (session.recording?.actions ?? []) as Record<string, unknown>[];
  const typed = actions.flatMap((action, index) => (typesAValue(action) ? [{ index, field: fieldOf(action) }] : []));
  const keep = useAction(
    ({ index, name }: { index: number; name: string }) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/secrets", {
          params: { path: { org, project, id: session.id } },
          body: { step: index, name },
        }),
      ),
    {
      success: (_, { name }) => `The spec reads it as process.env.${name}`,
      invalidates: [keys.sessions(org)],
      inline: true,
    },
  );
  if (typed.length === 0) return null;
  const field = typed.find((value) => value.index === step)?.field;
  return (
    <Section
      id="typed"
      title="Typed in clear"
      description="Values the spec holds as typed. Treat one as secret to read it from process.env instead."
    >
      <ul aria-label="Typed in clear" className="divide-y rounded-lg border bg-card">
        {typed.map((value) => (
          <li key={value.index} className="flex min-h-11 items-center gap-3 px-3">
            <span className="w-5 shrink-0 text-right type-meta text-faint tabular-nums">{value.index + 1}</span>
            <span className="min-w-0 flex-1 truncate">{value.field ?? "A field"}</span>
            <TreatAsSecretButton label={value.field} onClick={() => setStep(value.index)} />
          </li>
        ))}
      </ul>
      <TreatAsSecretDialog
        key={step}
        open={step !== undefined}
        onOpenChange={(open) => !open && setStep(undefined)}
        field={field}
        onKeep={(name) => step !== undefined && keep.mutateAsync({ index: step, name })}
      />
    </Section>
  );
}
