import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CircleCheck, CircleX, Compass, PenLine, Play, Save } from "lucide-react";
import { draftQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { StatusBadge } from "#/components/app/status";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import { Spinner } from "#/components/ui/spinner";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/drafts/$draftId")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(draftQuery(params.org, params.draftId)),
  head: () => ({ meta: [{ title: "Draft · ferricheck" }] }),
  component: DraftDetail,
});

const STEP = {
  explore: { icon: Compass, text: "Opening the page" },
  explored: { icon: Compass, text: "Read the page" },
  wrote: { icon: PenLine, text: "Wrote a script" },
  failed: { icon: CircleX, text: "The script failed" },
  passed: { icon: CircleCheck, text: "The script passed" },
} as const;

const SETTLED = new Set(["ready", "failed"]);

type Step = { step: keyof typeof STEP; at: string; error?: string; durationMs?: number };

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
    <Page className="max-w-5xl">
      <PageHeader
        title={draft.goal}
        description={
          <span className="flex items-center gap-2">
            <StatusBadge status={draft.status} /> {draft.url} · attempt {draft.attempts} of 3
          </span>
        }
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
      <div className="grid gap-4 lg:grid-cols-[300px_1fr]">
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Progress</CardTitle>
          </CardHeader>
          <CardContent>
            <ol className="flex flex-col gap-4">
              {steps.map((step, index) => {
                const Icon = STEP[step.step]?.icon ?? Play;
                return (
                  <li key={index} className="flex gap-3 text-sm">
                    <Icon
                      className={`mt-0.5 size-4 shrink-0 ${step.step === "failed" ? "text-destructive" : step.step === "passed" ? "text-success" : "text-muted-foreground"}`}
                    />
                    <div className="min-w-0">
                      <div>{STEP[step.step]?.text ?? step.step}</div>
                      <div className="text-xs text-muted-foreground">{ago(step.at)}</div>
                      {step.error && (
                        <pre className="mt-1 max-h-32 overflow-auto text-xs whitespace-pre-wrap text-destructive">
                          {step.error}
                        </pre>
                      )}
                    </div>
                  </li>
                );
              })}
              {working && (
                <li className="flex items-center gap-3 text-sm text-muted-foreground">
                  <Spinner />{" "}
                  {draft.status === "writing"
                    ? "Writing"
                    : draft.status === "trying"
                      ? "Running the script"
                      : "Exploring"}
                  …
                </li>
              )}
            </ol>
          </CardContent>
        </Card>
        <div className="flex flex-col gap-4">
          {draft.status === "failed" && (
            <Alert variant="destructive">
              <CircleX />
              <AlertTitle>No passing script after {draft.attempts} attempts</AlertTitle>
              <AlertDescription className="whitespace-pre-wrap">{draft.error}</AlertDescription>
            </Alert>
          )}
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Script</CardTitle>
            </CardHeader>
            <CardContent>
              {draft.script ? (
                <pre className="max-h-[36rem] overflow-auto rounded-md bg-muted p-4 font-mono text-xs leading-relaxed">
                  {draft.script}
                </pre>
              ) : (
                <p className="text-sm text-muted-foreground">The script appears here once it is written.</p>
              )}
            </CardContent>
          </Card>
        </div>
      </div>
    </Page>
  );
}
