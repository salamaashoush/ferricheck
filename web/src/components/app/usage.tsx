import { Link } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { BarChart3 } from "lucide-react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import {
  billingQuery,
  meteredUsageQuery,
  orgQuery,
  projectUsageQuery,
  projectsUsageQuery,
  usageQuery,
} from "#/api/queries";
import { BillingNotice, BrowserMinutes } from "#/components/app/billing";
import { ChartLegend, UsageChart, usageLegend } from "#/components/app/charts";
import { DataTable, Truncate, rowLink } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { StatStrip } from "#/components/app/stat";
import { statusLabel } from "#/components/app/status";
import { calendarDay, count, dollars } from "#/lib/format";
import { useServerMeta } from "#/lib/meta";

/** Time to the minute, as worker time and run time are counted. */
export function workerTime(seconds: number) {
  const minutes = Math.round(seconds / 60);
  if (minutes < 120) return `${count(minutes)} min`;
  return `${count(Math.round(minutes / 6) / 10)} h`;
}

/** A part of a whole, to one decimal below 10%. */
function share(part: number, whole: number) {
  if (whole <= 0) return "0%";
  const percent = (part / whole) * 100;
  return `${percent < 10 ? percent.toFixed(1) : Math.round(percent)}%`;
}

/** A filled bar for a used share of a limit, amber from 80% and red at the limit. */
export function Meter({
  label,
  used,
  limit,
  format = count,
}: {
  label: string;
  used: number;
  limit: number;
  format?: (n: number) => string;
}) {
  const ratio = Math.min(used / Math.max(limit, 1), 1);
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex justify-between gap-4">
        <span>{label}</span>
        <span className={cn("tabular-nums", ratio >= 1 ? "text-bad-foreground" : "text-muted-foreground")}>
          {format(used)} of {format(limit)}
        </span>
      </div>
      <div
        role="meter"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={limit}
        aria-valuenow={used}
        className="h-1.5 overflow-hidden rounded-full bg-muted"
      >
        <div
          className={cn("h-full rounded-full", ratio >= 1 ? "bg-bad" : ratio >= 0.8 ? "bg-warn" : "bg-primary")}
          style={{ width: `${ratio * 100}%` }}
        />
      </div>
    </div>
  );
}

const KINDS: Record<string, string> = {
  run: "Check runs",
  trial: "Tests",
  explore: "Drafts",
  session: "Browser sessions",
  suite: "Suite units",
};

/** One entry per day from the first to the last, a day without runs at zero, as the project's series is. */
function everyDay(from: string, to: string, days: Schemas["UsageDay"][]) {
  const known = new Map(days.map((day) => [day.day, day]));
  const out: { day: string; apiRuns: number; browserRuns: number }[] = [];
  for (let at = new Date(`${from}T00:00:00Z`); at <= new Date(`${to}T00:00:00Z`); at.setUTCDate(at.getUTCDate() + 1)) {
    const day = at.toISOString().slice(0, 10);
    out.push({ day, apiRuns: known.get(day)?.apiRuns ?? 0, browserRuns: known.get(day)?.browserRuns ?? 0 });
  }
  return out;
}

const month = (from: string, to: string) => `${calendarDay(from)} to ${calendarDay(to)}`;

/**
 * The organization's usage this month: what is metered, the runs of the
 * last 30 days, each project's share, and the work by kind and location.
 */
export function OrganizationUsage({ org }: { org: string }) {
  const meta = useServerMeta();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: usage } = useSuspenseQuery(usageQuery(org));
  const { data: metered } = useSuspenseQuery(meteredUsageQuery(org));
  const { data: billing } = useQuery({ ...billingQuery(org), enabled: meta.plans || meta.billing });
  const { data: projects } = useSuspenseQuery(projectsUsageQuery(org));
  const days = everyDay(metered.from, metered.to, usage.days);
  const runs = days.reduce((sum, day) => sum + day.apiRuns + day.browserRuns, 0);
  const browserRuns = days.reduce((sum, day) => sum + day.browserRuns, 0);
  const totalRuns = projects.reduce((sum, p) => sum + p.runs, 0);
  const totalWorkerSeconds = metered.byKind.reduce((sum, kind) => sum + kind.workerSeconds, 0);
  const kinds = meta.plans
    ? metered.byKind.filter((kind) => kind.public)
    : Array.from(
        metered.byKind
          .reduce((acc, kind) => {
            const key = `${kind.kind}-${kind.browser}`;
            const existing = acc.get(key);
            if (existing) {
              existing.jobs += kind.jobs;
              existing.workerSeconds += kind.workerSeconds;
              existing.platformJobs += kind.platformJobs;
            } else {
              acc.set(key, { ...kind });
            }
            return acc;
          }, new Map<string, Schemas["KindUsage"]>())
          .values(),
      );
  const pools = metered.pools.filter((pool) => !pool.public);
  return (
    <Page>
      <PageHeader
        title="Usage"
        meta={
          meta.plans
            ? [`${statusLabel(usage.plan)} plan`, month(metered.from, metered.to)]
            : [month(metered.from, metered.to)]
        }
        description={
          meta.plans ? (
            <>
              What {organization.name} used this month. Browser time on ferricheck's locations is metered against the
              plan; work the platform lost and ran again is never counted. The plan and its limits are in{" "}
              <Link to="/$org/settings/billing" params={{ org }} className="text-link hover:underline">
                Billing
              </Link>
              .
            </>
          ) : (
            `What ${organization.name} used this month across its projects and runners. Work the platform lost and ran again is never counted.`
          )
        }
      />
      <StatStrip
        items={[
          {
            label: meta.plans ? "Worker time on ferricheck" : "Worker time",
            value: workerTime(meta.plans ? metered.publicWorkerSeconds : totalWorkerSeconds),
            sub: "Every kind of work, counted each hour",
          },
          { label: "Runs", value: count(runs) },
          { label: "Browser runs", value: count(browserRuns) },
          { label: "Test results", value: count(metered.testResults), sub: "Counted each hour" },
        ]}
      />
      {meta.plans && billing?.usage.includedSeconds != null && (
        <Section
          id="browser-minutes"
          title="Browser minutes this billing period"
          description="What the plan meters: the time browser checks, suites and sessions hold a browser on ferricheck's locations."
        >
          <div className="flex flex-col gap-3">
            <BillingNotice billing={billing} />
            <Panel className="p-5">
              <BrowserMinutes billing={billing} />
            </Panel>
          </div>
        </Section>
      )}
      <Section
        id="runs"
        title="Runs this month"
        description={`${count(runs)} runs, ${count(browserRuns)} of them in a browser`}
        actions={<ChartLegend items={usageLegend} />}
      >
        <Panel className="px-2 pt-3 pb-1">
          <UsageChart days={days} />
        </Panel>
      </Section>
      <Section id="projects" title="By project" description="This month, the busiest first.">
        <DataTable
          label="Usage by project"
          rows={projects}
          rowKey={(p) => p.projectId}
          empty={
            <EmptyState
              icon={BarChart3}
              title="No projects yet"
              description="Each project's checks, runs and sessions show here once it has some."
            />
          }
          columns={[
            {
              id: "project",
              header: "Project",
              grow: true,
              cell: (p) => (
                <Link to="/$org/$project/usage" params={{ org, project: p.projectSlug }} className={rowLink}>
                  <Truncate>{p.projectName}</Truncate>
                </Link>
              ),
            },
            { id: "checks", header: "Checks", align: "end", cell: (p) => <Count n={p.checks} /> },
            { id: "runs", header: "Runs", align: "end", cell: (p) => <Count n={p.runs} /> },
            {
              id: "browser",
              header: "Browser runs",
              align: "end",
              hideBelow: "md",
              cell: (p) => <Count n={p.browserRuns} />,
            },
            {
              id: "time",
              header: "Run time",
              align: "end",
              hideBelow: "lg",
              cell: (p) => p.runSeconds > 0 && <span className="tabular-nums">{workerTime(p.runSeconds)}</span>,
            },
            {
              id: "sessions",
              header: "Sessions",
              align: "end",
              hideBelow: "lg",
              cell: (p) => <Count n={p.sessions} />,
            },
            {
              id: "suites",
              header: "Suite runs",
              align: "end",
              hideBelow: "xl",
              cell: (p) => <Count n={p.suiteRuns} />,
            },
            {
              id: "share",
              header: "Share of runs",
              align: "end",
              cell: (p) => <span className="text-muted-foreground tabular-nums">{share(p.runs, totalRuns)}</span>,
            },
          ]}
        />
      </Section>
      <Section
        id="metered"
        title={meta.plans ? "Metered this month" : "Concurrent sessions"}
        description={
          meta.plans
            ? "Browser sessions count against the plan's limit at once; work the platform lost or could not run is never counted."
            : "Peak concurrent browser sessions this month; work the platform lost or could not run is never counted."
        }
      >
        <Panel className="flex flex-col gap-3 p-4">
          {meta.plans ? (
            <Meter label="Browser sessions at once (peak)" used={metered.peakSessions} limit={metered.maxSessions} />
          ) : (
            <div className="flex justify-between gap-4">
              <span>Browser sessions at once (peak)</span>
              <span className="tabular-nums text-muted-foreground">{count(metered.peakSessions)}</span>
            </div>
          )}
          <p className="text-muted-foreground">
            {count(metered.openSessions)} open now. {count(metered.platformJobs)}{" "}
            {metered.platformJobs === 1 ? "job" : "jobs"} the platform lost or could not run, not counted.
          </p>
        </Panel>
      </Section>
      <AiSection ai={metered.ai} hasPlans={meta.plans} />
      {kinds.length > 0 && (
        <Section
          id="kinds"
          title="Worker time by kind"
          description={
            meta.plans
              ? "On ferricheck's locations. Rows with a browser are what the plan meters."
              : "Worker time grouped by job kind and browser engine."
          }
        >
          <DataTable
            label="Worker time by kind"
            rows={kinds}
            rowKey={(kind) => `${kind.kind}-${kind.browser}`}
            columns={[
              { id: "work", header: "Work", grow: true, cell: (kind) => KINDS[kind.kind] ?? kind.kind },
              {
                id: "browser",
                header: "Browser",
                cell: (kind) => <span className="text-muted-foreground">{kind.browser}</span>,
              },
              { id: "jobs", header: "Jobs", align: "end", cell: (kind) => <Count n={kind.jobs} /> },
              {
                id: "time",
                header: "Worker time",
                align: "end",
                cell: (kind) => <span className="tabular-nums">{workerTime(kind.workerSeconds)}</span>,
              },
            ]}
          />
        </Section>
      )}
      {pools.length > 0 && (
        <Section
          id="locations"
          title="Your locations"
          description={
            meta.plans
              ? "Work on the organization's own locations, never metered."
              : "Work on the organization's private locations."
          }
        >
          <DataTable
            label="Your locations"
            rows={pools}
            rowKey={(pool) => pool.locationId}
            columns={[
              { id: "name", header: "Location", grow: true, cell: (pool) => pool.name ?? "Deleted location" },
              { id: "jobs", header: "Jobs", align: "end", cell: (pool) => <Count n={pool.jobs} /> },
              { id: "peak", header: "Peak at once", align: "end", cell: (pool) => <Count n={pool.peakSlots} /> },
              {
                id: "average",
                header: "Average at once",
                align: "end",
                cell: (pool) => <span className="tabular-nums">{pool.averageSlots.toFixed(2)}</span>,
              },
            ]}
          />
        </Section>
      )}
    </Page>
  );
}

function Count({ n }: { n: number }) {
  return <span className="tabular-nums">{count(n)}</span>;
}

const FEATURES: Record<string, string> = {
  diagnosis: "Failure explanations",
  agent: "Agent",
  triage: "Agent triage",
};

function AiSection({ ai, hasPlans }: { ai: Schemas["AiUsage"]; hasPlans: boolean }) {
  return (
    <Section
      id="ai"
      title="AI"
      description={
        !hasPlans
          ? "Model calls, tokens and estimated cost at list prices."
          : ai.ownKey
            ? "The organization calls the model with its own Anthropic key, so none of this counts against the plan. Costs are at the model's list prices."
            : "Failure explanations count against the plan's monthly number; the agent's model cost against its monthly credit. Costs are at the model's list prices."
      }
    >
      <div className="flex flex-col gap-3">
        {hasPlans && !ai.ownKey && (
          <Panel className="flex flex-col gap-3 p-4">
            {ai.explanationsAllowed > 0 ? (
              <Meter label="Failures explained this month" used={ai.explanations} limit={ai.explanationsAllowed} />
            ) : (
              <p>Failure explanations are not part of this plan.</p>
            )}
            {ai.agentCreditCents > 0 && (
              <Meter
                label="Agent credit used this month"
                used={ai.agentMicros / 10_000}
                limit={ai.agentCreditCents}
                format={dollars}
              />
            )}
            <p className="text-muted-foreground">At most {count(ai.callsPerHour)} model calls an hour.</p>
          </Panel>
        )}
        {ai.features.length > 0 && (
          <DataTable
            label="AI usage by feature"
            rows={ai.features}
            rowKey={(feature) => feature.feature}
            columns={[
              {
                id: "feature",
                header: "Feature",
                grow: true,
                cell: (feature) => FEATURES[feature.feature] ?? feature.feature,
              },
              { id: "calls", header: "Model calls", align: "end", cell: (feature) => <Count n={feature.calls} /> },
              {
                id: "read",
                header: "Tokens read",
                align: "end",
                hideBelow: "md",
                cell: (feature) => (
                  <Count n={feature.inputTokens + feature.cacheReadTokens + feature.cacheWriteTokens} />
                ),
              },
              {
                id: "cached",
                header: "From cache",
                align: "end",
                hideBelow: "lg",
                cell: (feature) => (
                  <span className="text-muted-foreground tabular-nums">
                    {share(
                      feature.cacheReadTokens,
                      feature.inputTokens + feature.cacheReadTokens + feature.cacheWriteTokens,
                    )}
                  </span>
                ),
              },
              {
                id: "written",
                header: "Tokens written",
                align: "end",
                hideBelow: "md",
                cell: (feature) => <Count n={feature.outputTokens} />,
              },
              {
                id: "cost",
                header: "Cost",
                align: "end",
                cell: (feature) => <span className="tabular-nums">{dollars(feature.costMicros / 10_000)}</span>,
              },
            ]}
          />
        )}
      </div>
    </Section>
  );
}

/** One project's usage this month, with its share of the organization's. */
export function ProjectUsage({ org, project }: { org: string; project: string }) {
  const meta = useServerMeta();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: report } = useSuspenseQuery(projectUsageQuery(org, project));
  const own: Schemas["ProjectUsage"] = report.project;
  const whole = report.organization;
  const of = (part: number, total: number) => `${share(part, total)} of ${organization.name}'s`;
  const runs = report.days.reduce((sum, day) => sum + day.apiRuns + day.browserRuns, 0);
  return (
    <Page>
      <PageHeader
        title="Usage"
        meta={[month(report.from, report.to)]}
        description={
          <>
            What {own.projectName} used this month, and its share of {organization.name}'s.{" "}
            {meta.plans
              ? `What is billed, and the plan's limits, are ${organization.name}'s: `
              : "Organization-wide totals are in "}
            <Link to="/$org/usage" params={{ org }} className="text-link hover:underline">
              {organization.name}'s usage
            </Link>
            .
          </>
        }
      />
      <StatStrip
        items={[
          { label: "Checks", value: count(own.checks), sub: of(own.checks, whole.checks) },
          { label: "Runs", value: count(own.runs), sub: of(own.runs, whole.runs) },
          { label: "Run time", value: workerTime(own.runSeconds), sub: of(own.runSeconds, whole.runSeconds) },
          { label: "Browser sessions", value: count(own.sessions), sub: of(own.sessions, whole.sessions) },
        ]}
      />
      <Section
        id="runs"
        title="Runs this month"
        description={`${count(runs)} runs, ${count(own.browserRuns)} of them in a browser`}
        actions={<ChartLegend items={usageLegend} />}
      >
        <Panel className="px-2 pt-3 pb-1">
          <UsageChart days={report.days} />
        </Panel>
      </Section>
    </Page>
  );
}
