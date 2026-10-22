import { useQueries, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Check, FlaskConical, Play, Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import type { RefObject } from "react";
import { cn } from "cn";
import { api, errorMessage, unwrap } from "#/api/client";
import { environmentsQuery, locationsQuery, watchedJobQuery } from "#/api/queries";
import type { Job } from "#/api/queries";
import { TrialResult } from "#/components/app/check-form/trial-result";
import { configOf, tunnelOf, variablesOf } from "#/components/app/check-form/values";
import type { Assertion, CheckValues } from "#/components/app/check-form/values";
import { InlineAlert } from "#/components/app/inline-alert";
import { StatusBadge } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Kbd } from "#/components/ui/kbd";
import { Spinner } from "#/components/ui/spinner";
import { ms } from "#/lib/format";

type Trial = { location: string; id?: string; error?: string };

const FINISHED = ["done", "cancelled"];

/** What a test of this definition sends, so an edit afterwards marks the result stale. */
function fingerprint(values: CheckValues): string {
  return JSON.stringify([
    configOf(values),
    values.timeoutMs,
    values.projectId,
    values.environmentId,
    tunnelOf(values),
    variablesOf(values.variables),
  ]);
}

/**
 * Runs the definition as it stands, once from each chosen location, and
 * shows what each run recorded. Nothing is saved.
 */
export function TestPanel({
  org,
  values,
  runRef,
  onAddAssertion,
}: {
  org: string;
  values: CheckValues;
  /** Set to this panel's run, so the script editor's Cmd+Enter can start a test. */
  runRef: RefObject<(() => void) | null>;
  onAddAssertion: (assertion: Assertion) => void;
}) {
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const environment = useQuery(environmentsQuery(org)).data?.find((e) => e.id === values.environmentId);
  const fallback = locations.find((l) => l.runnersOnline > 0)?.id ?? locations[0]?.id;
  const [chosen, setChosen] = useState<string[]>(() =>
    values.locations.length > 0 ? values.locations : fallback ? [fallback] : [],
  );
  const [trials, setTrials] = useState<Trial[]>([]);
  const [active, setActive] = useState<string>();
  const [sent, setSent] = useState<string>();
  const [starting, setStarting] = useState(false);

  const statuses = useQueries({
    queries: trials.map((trial) => ({
      ...watchedJobQuery(org, trial.id ?? ""),
      enabled: Boolean(trial.id),
      select: (job: { status: string; result?: { status: string } | null }) => ({
        job: job.status,
        result: job.result?.status,
      }),
    })),
  });
  const running =
    starting || trials.some((trial, i) => trial.id && !FINISHED.includes(statuses[i]?.data?.job ?? "queued"));
  const queued = trials.flatMap((trial, i) => (trial.id && statuses[i]?.data?.job === "queued" ? [trial.id] : []));

  const start = async () => {
    const targets = chosen.length > 0 ? chosen : fallback ? [fallback] : [];
    if (targets.length === 0 || running) return;
    setStarting(true);
    setSent(fingerprint(values));
    setTrials(targets.map((location) => ({ location })));
    setActive(targets[0]);
    const body = {
      ...configOf(values),
      timeoutMs: values.timeoutMs,
      projectId: values.projectId,
      environmentId: values.environmentId || null,
      tunnelId: tunnelOf(values),
      variables: variablesOf(values.variables),
    };
    const started = await Promise.all(
      targets.map(async (location): Promise<Trial> => {
        try {
          const created = await unwrap(
            api.POST("/api/v1/orgs/{org}/checks/test", {
              params: { path: { org } },
              body: { ...body, locationId: location },
            }),
          );
          return { location, id: created.id };
        } catch (cause) {
          return { location, error: errorMessage(cause) };
        }
      }),
    );
    setTrials(started);
    setStarting(false);
  };

  const cancel = () =>
    Promise.all(
      queued.map((id) =>
        api.POST("/api/v1/orgs/{org}/jobs/{id}/cancel", { params: { path: { org, id } } }).catch(() => undefined),
      ),
    );

  useEffect(() => {
    runRef.current = () => void start();
  });

  const name = (id: string) => locations.find((l) => l.id === id)?.name ?? "Unknown location";
  const trial = trials.find((t) => t.location === active);
  const stale = sent !== undefined && !running && sent !== fingerprint(values);
  // One server error for every location (a bad URL, an unknown secret) reads better once.
  const shared =
    trials.length > 0 && trials.every((t) => t.error && t.error === trials[0].error) ? trials[0].error : undefined;

  return (
    <section aria-labelledby="test-heading" className="flex flex-col gap-3">
      <div>
        <h2 id="test-heading" className="flex items-center gap-2 type-heading">
          <FlaskConical className="size-4 text-muted-foreground" /> Test
        </h2>
        <p className="mt-0.5 text-muted-foreground">
          Runs this definition once from each location, without saving it,{" "}
          {environment ? (
            <>
              with the values of <span className="font-medium text-foreground">{environment.name}</span>.
            </>
          ) : (
            "with the project's values."
          )}
        </p>
      </div>
      <div className="flex flex-col gap-3 rounded-lg border bg-card p-3">
        <div role="group" aria-label="Locations to test from" className="flex flex-wrap gap-1.5">
          {locations.map((location) => {
            const on = chosen.includes(location.id);
            const offline = location.runnersOnline === 0;
            return (
              <button
                key={location.id}
                type="button"
                aria-pressed={on}
                onClick={() => setChosen(on ? chosen.filter((id) => id !== location.id) : [...chosen, location.id])}
                className={cn(
                  "inline-flex h-7 items-center gap-1.5 rounded-md border px-2.5 type-label transition-colors focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:outline-none",
                  on ? "border-primary/40 bg-primary/8 text-foreground" : "text-muted-foreground hover:bg-accent",
                )}
              >
                <span aria-hidden className={cn("size-1.5 rounded-full", offline ? "bg-neutral" : "bg-ok")} />
                {location.name}
                {offline && <span className="sr-only">(no runner online)</span>}
              </button>
            );
          })}
        </div>
        <div className="flex items-center gap-2">
          <Button type="button" onClick={() => void start()} disabled={running || chosen.length === 0}>
            {running ? <Spinner /> : <Play />}
            {running ? "Testing" : "Run test"}
          </Button>
          {queued.length > 0 && (
            <Button type="button" variant="outline" onClick={() => void cancel()}>
              <Square /> Cancel
            </Button>
          )}
          <span className="ml-auto hidden items-center gap-1 type-meta text-faint sm:flex">
            <Kbd>⌘</Kbd>
            <Kbd>↵</Kbd> in the editor
          </span>
        </div>
      </div>

      {stale && (
        <InlineAlert tone="info" title="Edited since this test ran">
          The results below are for the definition as it was. Run the test again to check the change.
        </InlineAlert>
      )}

      {shared ? (
        <InlineAlert tone="bad" title="The test did not start">
          {shared}
        </InlineAlert>
      ) : (
        trials.length > 0 && (
          <div className="flex flex-col gap-3">
            {trials.length > 1 && (
              <div role="tablist" aria-label="Results by location" className="flex flex-wrap gap-1 border-b">
                {trials.map((t, i) => {
                  const status = statuses[i]?.data;
                  return (
                    <button
                      key={t.location}
                      type="button"
                      role="tab"
                      aria-selected={t.location === active}
                      onClick={() => setActive(t.location)}
                      className={cn(
                        "-mb-px inline-flex items-center gap-1.5 border-b-2 px-2 py-1.5 type-label",
                        t.location === active ? "border-foreground" : "border-transparent text-muted-foreground",
                      )}
                    >
                      {name(t.location)}
                      {status?.result ? (
                        <StatusBadge status={status.result} />
                      ) : t.error ? (
                        <StatusBadge status="error" />
                      ) : (
                        <Spinner className="size-3" />
                      )}
                    </button>
                  );
                })}
              </div>
            )}
            {trial && (
              <TrialView
                org={org}
                trial={trial}
                location={name(trial.location)}
                values={values}
                tabbed={trials.length > 1}
                onAddAssertion={onAddAssertion}
              />
            )}
          </div>
        )
      )}
    </section>
  );
}

function TrialView({
  org,
  trial,
  location,
  values,
  tabbed,
  onAddAssertion,
}: {
  org: string;
  trial: Trial;
  location: string;
  values: CheckValues;
  tabbed: boolean;
  onAddAssertion: (assertion: Assertion) => void;
}) {
  const { data: job } = useQuery({ ...watchedJobQuery(org, trial.id ?? ""), enabled: Boolean(trial.id) });
  const report = job?.result ?? undefined;
  return (
    <div role={tabbed ? "tabpanel" : undefined} className="flex flex-col gap-3">
      <div className="flex items-center gap-2">
        {report ? <StatusBadge status={report.status} /> : trial.error ? <StatusBadge status="error" /> : <Spinner />}
        <span className="text-muted-foreground">
          {trial.error
            ? "Not started"
            : report
              ? `${location}, ${ms(report.durationMs)}`
              : job?.status === "leased"
                ? `Running at ${location}…`
                : `Waiting for a runner at ${location}…`}
        </span>
      </div>
      {trial.error && <p className="text-bad-foreground">{trial.error}</p>}
      {!report && job?.progress && job.progress.length > 0 && <LiveSteps steps={job.progress} />}
      {report && trial.id && (
        <TrialResult
          org={org}
          job={trial.id}
          report={report}
          kind={values.kind}
          script={values.browser.script}
          assertions={values.http.assertions}
          steps={values.kind === "multistep" ? values.multistep.steps.length : undefined}
          onAddAssertion={values.kind === "http" ? onAddAssertion : undefined}
        />
      )}
    </div>
  );
}

type Live = NonNullable<Job["progress"]>[number];

/** The steps of a browser test as the runner reports them, newest last. */
function LiveSteps({ steps }: { steps: Live[] }) {
  return (
    <ol aria-label="Steps so far" aria-live="polite" className="flex flex-col rounded-lg border bg-card py-1.5">
      {steps.map((step, index) => (
        <li
          key={index}
          className="flex items-center gap-2 py-1 pr-3 type-meta"
          style={{ paddingLeft: `${0.75 + step.depth * 1}rem` }}
        >
          {step.status === "running" ? (
            <Spinner className="size-3.5 shrink-0" />
          ) : step.status === "failed" ? (
            <X aria-label="Failed" className="size-3.5 shrink-0 text-bad-foreground" />
          ) : (
            <Check aria-label="Passed" className="size-3.5 shrink-0 text-ok-foreground" />
          )}
          <span className={cn("min-w-0 flex-1 truncate", step.category === "test.step" && "font-medium")}>
            {step.title}
          </span>
          {step.durationMs !== undefined && step.durationMs !== null && (
            <span className="text-faint tabular-nums">{ms(step.durationMs)}</span>
          )}
        </li>
      ))}
    </ol>
  );
}
