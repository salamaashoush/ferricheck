import { useQueries, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Check, RotateCw, Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import type { RefObject } from "react";
import { cn } from "cn";
import { api, errorMessage, unwrap } from "#/api/client";
import { environmentsQuery, projectLocationsQuery, watchedJobQuery } from "#/api/queries";
import type { Job } from "#/api/queries";
import { TrialResult } from "#/components/app/check-form/trial-result";
import { configOf, labelsOf, tunnelOf, variablesOf } from "#/components/app/check-form/values";
import type { Assertion, CheckValues } from "#/components/app/check-form/values";
import { InlineAlert } from "#/components/app/inline-alert";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { ms } from "#/lib/format";

type Trial = { location: string; id?: string; error?: string };

const FINISHED = ["done", "cancelled"];

/** What a test of this definition sends, so an edit afterwards marks the result stale. */
function fingerprint(values: CheckValues): string {
  return JSON.stringify([
    configOf(values),
    values.timeoutMs,
    values.environmentId,
    tunnelOf(values),
    variablesOf(values.variables),
    labelsOf(values),
  ]);
}

export type TestStatus = { running: boolean };

/**
 * Runs the definition as it stands, once from each chosen location, and
 * shows what each run recorded. Nothing is saved. It stays mounted while
 * hidden so a closed panel keeps its last results, and the form's Run test
 * and the editor's Cmd+Enter start it through `runRef`.
 */
export function TestPanel({
  org,
  project,
  values,
  runRef,
  onStatus,
  onClose,
  onAddAssertion,
}: {
  org: string;
  project: string;
  values: CheckValues;
  runRef: RefObject<(() => void) | null>;
  onStatus: (status: TestStatus) => void;
  onClose: () => void;
  onAddAssertion: (assertion: Assertion) => void;
}) {
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const environment = useQuery(environmentsQuery(org, project)).data?.find((e) => e.id === values.environmentId);
  const fallback = locations.find((l) => l.status === "online")?.id ?? locations[0]?.id;
  const [chosen, setChosen] = useState<string[]>(() =>
    values.locations.length > 0 ? values.locations : fallback ? [fallback] : [],
  );
  const [trials, setTrials] = useState<Trial[]>([]);
  const [active, setActive] = useState<string>();
  const [sent, setSent] = useState<string>();
  const [starting, setStarting] = useState(false);

  const statuses = useQueries({
    queries: trials.map((trial) => ({
      ...watchedJobQuery(org, project, trial.id ?? ""),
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
      environmentId: values.environmentId || null,
      tunnelId: tunnelOf(values),
      variables: variablesOf(values.variables),
      runnerLabels: labelsOf(values),
    };
    const started = await Promise.all(
      targets.map(async (location): Promise<Trial> => {
        try {
          const created = await unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/checks/test", {
              params: { path: { org, project } },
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
        api
          .POST("/api/v1/orgs/{org}/projects/{project}/jobs/{id}/cancel", { params: { path: { org, project, id } } })
          .catch(() => undefined),
      ),
    );

  useEffect(() => {
    runRef.current = () => void start();
  });
  useEffect(() => onStatus({ running }), [running, onStatus]);

  const name = (id: string) => locations.find((l) => l.id === id)?.name ?? "Unknown location";
  const trial = trials.find((t) => t.location === active);
  const stale = sent !== undefined && !running && sent !== fingerprint(values);
  // One server error for every location (a bad URL, an unknown secret) reads better once.
  const firstError = trials[0]?.error;
  const shared = firstError && trials.every((t) => t.error === firstError) ? firstError : undefined;

  return (
    <section aria-labelledby="test-heading" className="flex flex-col gap-4">
      <div className="flex items-start gap-3">
        <div className="min-w-0 flex-1">
          <h2 id="test-heading" className="type-heading">
            Test results
          </h2>
          <p className="mt-0.5 type-meta text-muted-foreground">
            Run once from each location without saving,{" "}
            {environment ? (
              <>
                with the values of <span className="font-medium text-foreground">{environment.name}</span>.
              </>
            ) : (
              "with the project's values."
            )}
          </p>
        </div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => void start()}
          disabled={running || chosen.length === 0}
        >
          {running ? <Spinner /> : <RotateCw />}
          Run again
        </Button>
        <Button type="button" variant="ghost" size="icon-sm" aria-label="Close test results" onClick={onClose}>
          <X />
        </Button>
      </div>
      <div className="flex flex-wrap items-center gap-1.5">
        <div role="group" aria-label="Locations to test from" className="flex min-w-0 flex-1 flex-wrap gap-1.5">
          {locations.map((location) => {
            const on = chosen.includes(location.id);
            const offline = location.status !== "online";
            return (
              <button
                key={location.id}
                type="button"
                aria-pressed={on}
                onClick={() => setChosen(on ? chosen.filter((id) => id !== location.id) : [...chosen, location.id])}
                className={cn(
                  "inline-flex h-7 items-center gap-1.5 rounded-md border px-2.5 type-label transition-colors focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:outline-none",
                  on ? "border-border-strong bg-accent text-foreground" : "text-muted-foreground hover:bg-accent",
                )}
              >
                <span aria-hidden className={cn("size-1.5 rounded-full", offline ? "bg-neutral" : "bg-ok")} />
                {location.name}
                {offline && <span className="sr-only">({statusLabel(location.status).toLowerCase()})</span>}
              </button>
            );
          })}
        </div>
        {queued.length > 0 && (
          <Button type="button" variant="outline" size="sm" onClick={() => void cancel()}>
            <Square /> Cancel
          </Button>
        )}
      </div>

      {stale && (
        <InlineAlert tone="info" title="Edited since this test ran">
          These results are for the definition as it was. Run it again to check the change.
        </InlineAlert>
      )}

      {shared ? (
        <InlineAlert tone="bad" title="The test did not start">
          {shared}
        </InlineAlert>
      ) : trials.length === 0 ? (
        <p className="text-muted-foreground">Pick where to run it, then Run test.</p>
      ) : (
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
              project={project}
              trial={trial}
              location={name(trial.location)}
              values={values}
              tabbed={trials.length > 1}
              onAddAssertion={onAddAssertion}
            />
          )}
        </div>
      )}
    </section>
  );
}

function TrialView({
  org,
  project,
  trial,
  location,
  values,
  tabbed,
  onAddAssertion,
}: {
  org: string;
  project: string;
  trial: Trial;
  location: string;
  values: CheckValues;
  tabbed: boolean;
  onAddAssertion: (assertion: Assertion) => void;
}) {
  const { data: job } = useQuery({ ...watchedJobQuery(org, project, trial.id ?? ""), enabled: Boolean(trial.id) });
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
          project={project}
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
