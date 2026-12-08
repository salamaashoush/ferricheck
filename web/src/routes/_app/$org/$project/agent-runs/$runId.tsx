import { Link, createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Bot, Check, CircleAlert, Hand, MessageSquare, Sparkles, Wrench } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { agentRunQuery, browserSessionQuery, incidentQuery, keys, meQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { CodeDiff } from "#/components/app/code/code-diff";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { Disclosure } from "#/components/app/disclosure";
import { EmptyState } from "#/components/app/empty-state";
import { useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { TaskVerdictBadge } from "#/components/app/sections/agent-runs";
import { SessionCondition } from "#/components/app/session/header";
import { LiveSession, SessionScreen } from "#/components/app/session/live";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { AUTONOMY, STOPPED, callTitle, isOver, isTaskRun, parseTaskResult, usd } from "#/lib/agent";
import { isOpen } from "#/lib/browser-sessions";
import { incidentRef } from "#/lib/incidents";
import { inProject } from "#/lib/moved";

type Run = Schemas["AgentRun"];
type Action = Schemas["AgentAction"];
type Entry = Schemas["AgentTranscriptEntry"];

const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const Route = createFileRoute("/_app/$org/$project/agent-runs/$runId")({
  loader: async ({ context, params, location }) => {
    if (!ID.test(params.runId)) throw notFound();
    const run = await inProject(context, location, params, { kind: "agent_run", id: params.runId }, () =>
      context.queryClient.ensureQueryData(agentRunQuery(params.org, params.project, params.runId)),
    );
    return {
      crumb: isTaskRun(run) ? "Browser task" : run.kind === "author" ? "Write a check" : "Work an incident",
    };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: AgentRunPage,
});

function AgentRunPage() {
  const { org, project, runId } = Route.useParams();
  const { data: run } = useSuspenseQuery({
    ...agentRunQuery(org, project, runId),
    // Live events refresh this; polling covers a dropped event stream.
    refetchInterval: (query) => (query.state.data && !isOver(query.state.data) ? 4000 : false),
  });
  const incident = useQuery({
    ...incidentQuery(org, project, run.incidentId ?? ""),
    enabled: !!run.incidentId,
  }).data;
  const taskRun = isTaskRun(run);
  const taskResult = parseTaskResult(run);
  const title = taskRun
    ? (run.goal ?? "Browser task")
    : run.kind === "author"
      ? (run.goal ?? "Write a check")
      : incident
        ? `${incidentRef(incident)}: ${incident.title}`
        : "Work an incident";
  const pending = (run.actions ?? []).filter((action) => action.status === "pending");
  return (
    <Page>
      <PageHeader
        lead={<Sparkles className="size-4 text-muted-foreground" />}
        title={title}
        badge={
          <span className="inline-flex items-center gap-2">
            <StatusBadge status={run.status} label={run.status === "paused" ? "Taken over" : undefined} />
            {taskResult?.verdict && <TaskVerdictBadge verdict={taskResult.verdict} />}
          </span>
        }
        meta={[
          taskRun ? "Runs a browser task" : run.kind === "author" ? "Writes a check" : "Works an incident",
          run.createdBy
            ? `Started by ${run.createdBy}`
            : run.createdVia === "system"
              ? "Started by the incident"
              : null,
          <Timestamp key="at" iso={run.createdAt} />,
        ]}
        actions={<RunActions org={org} project={project} run={run} />}
      />
      <DetailLayout>
        <DetailMain>
          <div className="flex flex-col gap-6">
            <Outcome org={org} project={project} run={run} />
            {taskResult && (
              <Section
                id="task-result"
                title="Task output"
                description="Structured verdict and extracted JSON data returned by the autonomous browser task."
              >
                <Panel className="flex flex-col gap-3 p-4">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="type-label text-muted-foreground">Verdict</span>
                    {taskResult.verdict ? (
                      <TaskVerdictBadge verdict={taskResult.verdict} />
                    ) : (
                      <span className="type-meta text-faint">—</span>
                    )}
                  </div>
                  {taskResult.summary && (!isOver(run) || taskResult.summary.trim() !== (run.summary ?? "").trim()) && (
                    <p className="type-prose text-foreground">{taskResult.summary}</p>
                  )}
                  {taskResult.data !== undefined && (
                    <div className="flex flex-col gap-1.5">
                      <span className="type-label text-muted-foreground">Structured data</span>
                      <CodeBlock code={JSON.stringify(taskResult.data, null, 2)} language="json" />
                    </div>
                  )}
                </Panel>
              </Section>
            )}
            <StatStrip
              items={[
                { label: "Turns", value: run.used.turns, sub: `of ${run.budget.turns}` },
                { label: "Time", value: minutes(run.used.seconds), sub: `of ${run.budget.minutes} min` },
                {
                  label: "Cost",
                  value: usd(run.used.costMicros),
                  sub: `of ${usd(run.budget.cents * 10_000)}`,
                  tone: run.stopReason === "dollars" ? "warn" : undefined,
                },
              ]}
            />
            {pending.length > 0 && (
              <Section
                id="waiting"
                title="Waiting for you"
                description="The agent proposes these. Nothing happens until you approve."
              >
                <div className="flex flex-col gap-3">
                  {pending.map((action) => (
                    <Proposal key={action.id} org={org} project={project} run={run} action={action} />
                  ))}
                </div>
              </Section>
            )}
            <Browser org={org} project={project} run={run} />
            <Section
              id="transcript"
              title="Transcript"
              description="What the agent said and did, in order. Page text it read is shown as it read it."
            >
              <Transcript run={run} />
            </Section>
          </div>
        </DetailMain>
        <DetailRail>
          <Facts org={org} project={project} run={run} />
          <Done actions={(run.actions ?? []).filter((action) => action.status !== "pending")} />
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}

const minutes = (seconds: number) =>
  seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, "0")}s`;

function RunActions({ org, project, run }: { org: string; project: string; run: Run }) {
  const rights = useRights(org);
  const canCancel = rights.project(project, "checks.edit") || rights.project(project, "incidents.respond");
  const drive = rights.project(project, "sessions.run");
  const may = canCancel || (isTaskRun(run) && drive);
  const path = { params: { path: { org, project, id: run.id } } };
  const invalidates = [keys.agentRuns(org), keys.sessions(org)];
  const session = run.sessionId ? { params: { path: { org, project, id: run.sessionId } } } : undefined;
  const take = useAction(
    async () => {
      const taken = await unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/take-over", path));
      if (session) await unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control", session));
      return taken;
    },
    { invalidates, success: "You have the browser. The agent waits until you hand it back." },
  );
  const [handing, setHanding] = useState(false);
  const cancel = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/cancel", path)),
    { invalidates, success: "Cancelled" },
  );
  if (!may || isOver(run)) return null;
  return (
    <>
      {!drive ? null : run.status === "paused" ? (
        <Button onClick={() => setHanding(true)}>
          <Bot aria-hidden="true" /> Hand back
        </Button>
      ) : (
        run.sessionId && (
          <Button variant="outline" onClick={() => take.mutate(undefined)} disabled={take.isPending}>
            <Hand aria-hidden="true" /> Take over
          </Button>
        )
      )}
      {canCancel && (
        <ConfirmDialog
          title="Cancel this run?"
          description="The agent stops where it is and its browser closes. What it already did stays done; its proposals are rejected."
          action="Cancel run"
          cancelLabel="Keep running"
          onConfirm={() => cancel.mutateAsync(undefined)}
        >
          <Button variant="outline" disabled={run.cancelRequested}>
            Cancel
          </Button>
        </ConfirmDialog>
      )}
      <HandBack org={org} project={project} run={run} open={handing} onOpenChange={setHanding} />
    </>
  );
}

function HandBack({
  org,
  project,
  run,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  run: Run;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const form = useAppForm({
    defaultValues: { note: "" },
    onSubmit: async ({ value }) => {
      if (run.sessionId)
        await api.DELETE("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/control", {
          params: { path: { org, project, id: run.sessionId } },
        });
      await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/hand-back", {
          params: { path: { org, project, id: run.id } },
          body: { note: value.note.trim() || null },
        }),
      );
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Hand the browser back"
      description="The agent carries on from the page as you left it."
      submitLabel="Hand back"
      errorTitle="Not handed back"
      form={form}
    >
      <form.AppField name="note">
        {(field) => (
          <field.TextareaField
            label="Note for the agent"
            rows={3}
            placeholder="I accepted the cookie banner and signed in."
            description="Optional. What you did, or what it should do next."
          />
        )}
      </form.AppField>
    </FormDialog>
  );
}

/** How the run ended, or what it waits on. */
function Outcome({ org, project, run }: { org: string; project: string; run: Run }) {
  if (run.status === "paused")
    return (
      <InlineAlert tone="warn" title="A person has the browser">
        The agent takes no step until it is handed back.
      </InlineAlert>
    );
  if (run.cancelRequested && !isOver(run)) return <InlineAlert title="Cancelling" />;
  if (!isOver(run)) return null;
  const why = run.stopReason ? (STOPPED[run.stopReason] ?? run.stopReason) : undefined;
  const check = (run.actions ?? []).find((action) => action.tool === "create_check" && action.status === "done");
  const created = check?.result as { id?: string } | null | undefined;
  return (
    <InlineAlert
      tone={
        run.status === "succeeded"
          ? "ok"
          : run.status === "failed"
            ? "bad"
            : run.status === "cancelled"
              ? "neutral"
              : "warn"
      }
      title={why ?? "Over"}
      action={
        created?.id && (
          <Button size="sm" variant="outline" asChild>
            <Link to="/$org/$project/checks/$checkId" params={{ org, project, checkId: created.id }}>
              View the check
            </Link>
          </Button>
        )
      }
    >
      {run.summary}
    </InlineAlert>
  );
}

/** The run's browser while it is open; a link to its replay once it closed. */
function Browser({ org, project, run }: { org: string; project: string; run: Run }) {
  const session = useQuery({
    ...browserSessionQuery(org, project, run.sessionId ?? ""),
    enabled: !!run.sessionId,
    refetchInterval: (query) => (query.state.data && isOpen(query.state.data) ? 5000 : false),
  }).data;
  const me = useQuery(meQuery).data?.user.id;
  if (!run.sessionId || !session) return null;
  if (!isOpen(session))
    return (
      <Section id="browser" title="Browser">
        <InlineAlert
          title="The browser has closed"
          action={
            <Button size="sm" variant="outline" asChild>
              <Link to="/$org/$project/sessions/$sessionId" params={{ org, project, sessionId: session.id }}>
                {session.replay ? "Watch the replay" : "View the session"}
              </Link>
            </Button>
          }
        />
      </Section>
    );
  return (
    <Section
      id="browser"
      title="Browser"
      description={
        run.status === "paused"
          ? "Take control of the page to use it; hand the run back when you are done."
          : "Watch the agent work. Take over to use the page yourself."
      }
    >
      <LiveSession org={org} project={project} session={session}>
        <div className="flex flex-col gap-3">
          {/* Paused, the run's own MCP connection stays open but drives nothing. */}
          {run.status !== "paused" && <SessionCondition org={org} project={project} session={session} me={me} />}
          <SessionScreen session={session} me={me} />
        </div>
      </LiveSession>
    </Section>
  );
}

const LANGUAGE: Record<string, "typescript" | "json"> = { script: "typescript" };

/** One proposal: what it changes, with a diff for a check, and the decision. */
function Proposal({ org, project, run, action }: { org: string; project: string; run: Run; action: Action }) {
  const path = { params: { path: { org, project, id: run.id, action: action.id } } };
  const invalidates = [keys.agentRuns(org), keys.checks(org), keys.incidents(org)];
  const approve = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/actions/{action}/approve", path)),
    { invalidates, success: "Approved" },
  );
  const [rejecting, setRejecting] = useState(false);
  const form = useAppForm({
    defaultValues: { note: "" },
    onSubmit: async ({ value }) => {
      await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/agent-runs/{id}/actions/{action}/reject", {
          ...path,
          body: { note: value.note.trim() || null },
        }),
      );
    },
  });
  const rights = useRights(org);
  const may = rights.project(project, "checks.edit") || rights.project(project, "incidents.respond");
  return (
    <Panel className="flex flex-col gap-3 p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <p className="font-medium">{action.summary}</p>
          <p className="type-meta text-muted-foreground">
            {callTitle(action.tool, action.input as Record<string, unknown>)} · <Timestamp iso={action.createdAt} />
          </p>
        </div>
        {may && (
          <div className="flex gap-2">
            <Button variant="outline" size="sm" onClick={() => setRejecting(true)}>
              Reject
            </Button>
            <Button size="sm" onClick={() => approve.mutate(undefined)} disabled={approve.isPending}>
              <Check /> Approve
            </Button>
          </div>
        )}
      </div>
      <ActionChange action={action} />
      <FormDialog
        open={rejecting}
        onOpenChange={setRejecting}
        title="Reject the proposal"
        description="The agent is told it was rejected and why, and tries another way."
        submitLabel="Reject"
        destructive
        errorTitle="Not rejected"
        form={form}
      >
        <form.AppField name="note">
          {(field) => <field.TextareaField label="Why" rows={3} description="Optional. The agent reads it." />}
        </form.AppField>
      </FormDialog>
    </Panel>
  );
}

/** A new check's script and definition, or a changed check's before and after. */
function ActionChange({ action }: { action: Action }) {
  const diff = action.diff as { before?: Record<string, unknown> | null; after?: Record<string, unknown> } | null;
  if (diff?.after && !diff.before) {
    const config = diff.after.config as Record<string, unknown> | undefined;
    return (
      <div className="flex flex-col gap-3">
        {typeof config?.script === "string" && <CodeBlock code={config.script} language="typescript" />}
        <Disclosure label="The whole definition">
          <CodeBlock code={JSON.stringify(diff.after, null, 2)} language="json" />
        </Disclosure>
      </div>
    );
  }
  if (diff?.after) {
    const before = diff.before ?? {};
    const script = (value: Record<string, unknown>) =>
      typeof (value.config as Record<string, unknown> | undefined)?.script === "string"
        ? ((value.config as Record<string, unknown>).script as string)
        : undefined;
    const after = script(diff.after);
    const rest = (value: Record<string, unknown>) => {
      const config = { ...(value.config as Record<string, unknown> | undefined) };
      delete config.script;
      return JSON.stringify({ ...value, config }, null, 2);
    };
    return (
      <div className="flex flex-col gap-3">
        {after !== undefined && <CodeDiff before={script(before) ?? ""} after={after} language={LANGUAGE.script} />}
        <Disclosure label="The whole definition">
          <CodeDiff before={rest(before)} after={rest(diff.after)} language="json" />
        </Disclosure>
      </div>
    );
  }
  return <CodeBlock code={JSON.stringify(action.input, null, 2)} language="json" />;
}

/** The transcript in order: what it said, each call with its result folded under it. */
function Transcript({ run }: { run: Run }) {
  const entries = run.transcript ?? [];
  if (entries.length === 0)
    return (
      <Panel>
        <EmptyState variant="inline" title={isOver(run) ? "The agent said nothing." : "The agent is starting."} />
      </Panel>
    );
  const results = new Map<string, Entry>();
  for (const entry of entries) if (entry.kind === "tool_result" && entry.callId) results.set(entry.callId, entry);
  return (
    <Panel className="p-4">
      <ol aria-label="Transcript" className="flex flex-col gap-4">
        {entries.map((entry, i) => {
          if (entry.kind === "brief" || entry.kind === "text")
            return (
              <li key={i} className="flex gap-3">
                {entry.kind === "brief" ? <Step icon={MessageSquare} /> : <Step icon={Bot} />}
                <p
                  className={cn(
                    "min-w-0 type-prose break-words whitespace-pre-wrap",
                    entry.kind === "brief" && "text-muted-foreground",
                  )}
                >
                  {entry.text}
                </p>
              </li>
            );
          if (entry.kind !== "tool_call") return null;
          const result = entry.callId ? results.get(entry.callId) : undefined;
          return (
            <li key={i} className="flex gap-3">
              <Step icon={result?.isError ? CircleAlert : Wrench} warn={result?.isError} />
              <div className="flex min-w-0 flex-1 flex-col gap-1">
                <span className="break-words">
                  {callTitle(entry.tool ?? "", entry.input as Record<string, unknown>)}
                </span>
                <Disclosure label={result ? "Input and result" : "Input"}>
                  <div className="flex flex-col gap-2">
                    <CodeBlock code={JSON.stringify(entry.input ?? {}, null, 2)} language="json" />
                    {result?.text && <CodeBlock code={result.text} wrap />}
                  </div>
                </Disclosure>
              </div>
            </li>
          );
        })}
      </ol>
    </Panel>
  );
}

function Step({ icon: Icon, warn }: { icon: LucideIcon; warn?: boolean }) {
  return (
    <span
      className={cn(
        "mt-0.5 grid size-[19px] shrink-0 place-items-center rounded-full border bg-card [&_svg]:size-3",
        warn ? "text-warn-foreground" : "text-muted-foreground",
      )}
    >
      <Icon aria-hidden />
    </span>
  );
}

function Facts({ org, project, run }: { org: string; project: string; run: Run }) {
  const findings = (run.result as { findings?: { category?: string; confidence?: number } } | null)?.findings;
  const taskResult = parseTaskResult(run);
  return (
    <Panel className="p-4">
      <KeyValue
        items={[
          { label: "Status", value: <StatusBadge status={run.status} /> },
          ...(taskResult?.verdict
            ? [{ label: "Verdict", value: <TaskVerdictBadge verdict={taskResult.verdict} /> }]
            : []),
          ...(run.url ? [{ label: "Start URL", value: <span className="break-all">{run.url}</span> }] : []),
          ...(run.incidentId
            ? [
                {
                  label: "Incident",
                  value: (
                    <Link
                      to="/$org/$project/incidents/$incidentId"
                      params={{ org, project, incidentId: run.incidentId }}
                      className="underline-offset-4 hover:underline"
                    >
                      View the incident
                    </Link>
                  ),
                },
              ]
            : []),
          ...(findings?.category
            ? [
                {
                  label: "Finding",
                  value: `${findings.category.replaceAll("_", " ")}, ${Math.round((findings.confidence ?? 0) * 100)}% sure`,
                },
              ]
            : []),
          ...(run.kind === "incident" ? [{ label: "Autonomy", value: AUTONOMY[run.autonomy].label }] : []),
          ...(run.credentials.length > 0
            ? [{ label: "Credentials", value: <span className="font-mono">{run.credentials.join(", ")}</span> }]
            : []),
          { label: "Model", value: <span className="font-mono">{run.model}</span> },
          ...(run.finishedAt ? [{ label: "Finished", value: <Timestamp iso={run.finishedAt} absolute /> }] : []),
        ]}
      />
    </Panel>
  );
}

function Done({ actions }: { actions: Action[] }) {
  if (actions.length === 0) return null;
  return (
    <section aria-labelledby="agent-actions" className="mt-6">
      <h2 id="agent-actions" className="mb-3 type-heading">
        What it changed
      </h2>
      <ul className="flex flex-col gap-3">
        {actions.map((action) => (
          <li key={action.id} className="flex flex-col gap-0.5">
            <span className="flex items-center gap-2">
              <StatusBadge status={action.status} />
              {action.autonomous && <span className="type-meta text-muted-foreground">on its own</span>}
            </span>
            <span className="break-words">{action.summary}</span>
            {(action.decidedBy || action.error) && (
              <span className="type-meta text-muted-foreground">
                {action.error ?? `${action.status === "rejected" ? "Rejected" : "Approved"} by ${action.decidedBy}`}
              </span>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}
