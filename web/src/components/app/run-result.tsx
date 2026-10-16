import { Check, X } from "lucide-react";
import type { Schemas } from "#/api/client";
import { StatusBadge } from "#/components/app/status";
import { ms } from "#/lib/format";

type Detail = Schemas["RunDetail"];

const PHASES: { key: keyof Schemas["Timings"]; label: string; color: string }[] = [
  { key: "dnsMs", label: "DNS", color: "bg-chart-1" },
  { key: "connectMs", label: "Connect", color: "bg-chart-2" },
  { key: "tlsMs", label: "TLS", color: "bg-chart-3" },
  { key: "firstByteMs", label: "First byte", color: "bg-chart-4" },
];

/** The request's phases as a waterfall. */
export function Timings({ timings }: { timings: Schemas["Timings"] }) {
  const total = Math.max(timings.totalMs, 1);
  let offset = 0;
  return (
    <div className="flex flex-col gap-1.5 text-xs">
      {PHASES.map(({ key, label, color }) => {
        const value = timings[key] as number | null | undefined;
        if (value == null) return null;
        const left = (offset / total) * 100;
        offset += value;
        return (
          <div key={key} className="grid grid-cols-[80px_1fr_64px] items-center gap-2">
            <span className="text-muted-foreground">{label}</span>
            <div className="relative h-2 rounded bg-muted">
              <div
                className={`absolute h-2 rounded ${color}`}
                style={{ left: `${left}%`, width: `${Math.max((value / total) * 100, 1)}%` }}
              />
            </div>
            <span className="text-right tabular-nums">{ms(value)}</span>
          </div>
        );
      })}
      <div className="grid grid-cols-[80px_1fr_64px] gap-2 font-medium">
        <span>Total</span>
        <span />
        <span className="text-right tabular-nums">{ms(timings.totalMs)}</span>
      </div>
    </div>
  );
}

export function Assertions({ assertions }: { assertions: Schemas["AssertionResult"][] }) {
  return (
    <ul className="flex flex-col gap-1 text-sm">
      {assertions.map((assertion, index) => (
        <li key={index} className="flex items-start gap-2">
          {assertion.passed ? (
            <Check className="mt-0.5 size-4 text-success" />
          ) : (
            <X className="mt-0.5 size-4 text-destructive" />
          )}
          <span>
            <span className="font-medium">{assertion.source.replaceAll("_", " ")}</span>
            {assertion.property && <code className="mx-1 text-xs">{assertion.property}</code>}{" "}
            {assertion.comparison.replaceAll("_", " ")}{" "}
            {assertion.target && <code className="text-xs">{assertion.target}</code>}
            <span className="text-muted-foreground">
              {" "}
              · got {assertion.actual ? <code className="text-xs">{assertion.actual.slice(0, 80)}</code> : "nothing"}
            </span>
          </span>
        </li>
      ))}
    </ul>
  );
}

export function Tests({ tests }: { tests: Schemas["TestOutcome"][] }) {
  return (
    <ul className="flex flex-col gap-2 text-sm">
      {tests.map((test, index) => (
        <li key={index} className="flex flex-col gap-1">
          <div className="flex items-center gap-2">
            {test.status === "passed" ? (
              <Check className="size-4 text-success" />
            ) : (
              <X className="size-4 text-destructive" />
            )}
            <span className="font-medium">{test.title}</span>
            <span className="ml-auto text-muted-foreground tabular-nums">{ms(test.durationMs)}</span>
          </div>
          {test.error && (
            <pre className="overflow-x-auto rounded bg-muted p-2 text-xs whitespace-pre-wrap">{test.error}</pre>
          )}
        </li>
      ))}
    </ul>
  );
}

/** A compact view of a report: status, error, and whatever detail it has. */
export function RunResult({
  report,
}: {
  report: { status: string; durationMs: number; error?: string | null; detail?: Detail };
}) {
  const detail = report.detail;
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-2">
        <StatusBadge status={report.status} />
        <span className="text-sm text-muted-foreground tabular-nums">{ms(report.durationMs)}</span>
      </div>
      {report.error && (
        <pre className="overflow-x-auto rounded bg-destructive/10 p-2 text-xs whitespace-pre-wrap text-destructive">
          {report.error}
        </pre>
      )}
      {detail?.timings && <Timings timings={detail.timings} />}
      {detail?.webVitals && <VitalsCards vitals={detail.webVitals} />}
      {detail?.assertions && detail.assertions.length > 0 && <Assertions assertions={detail.assertions} />}
      {detail?.tests && detail.tests.length > 0 && <Tests tests={detail.tests} />}
      {detail?.response && (
        <details className="text-xs">
          <summary className="cursor-pointer text-muted-foreground">Response {detail.response.status}</summary>
          <pre className="mt-2 max-h-64 overflow-auto rounded bg-muted p-2 whitespace-pre-wrap">
            {detail.response.bodyPreview}
          </pre>
        </details>
      )}
    </div>
  );
}

type Vitals = Schemas["WebVitals"];

/** Google's "good" and "poor" thresholds for each Core Web Vital. */
const RATING: Record<string, [number, number]> = {
  lcpMs: [2500, 4000],
  fcpMs: [1800, 3000],
  cls: [0.1, 0.25],
  ttfbMs: [800, 1800],
};

function rating(key: string, value: number | null | undefined): string {
  const bounds = RATING[key];
  if (value == null || !bounds) return "";
  if (value <= bounds[0]) return "text-success";
  if (value <= bounds[1]) return "text-warning";
  return "text-destructive";
}

export function VitalsCards({ vitals }: { vitals: Vitals }) {
  const cards: [string, string, string][] = [
    ["lcpMs", "LCP", ms(vitals.lcpMs)],
    ["fcpMs", "FCP", ms(vitals.fcpMs)],
    ["cls", "CLS", vitals.cls == null ? "—" : vitals.cls.toFixed(3)],
    ["ttfbMs", "TTFB", ms(vitals.ttfbMs)],
    ["loadMs", "Load", ms(vitals.loadMs)],
    ["requests", "Requests", `${vitals.requests} · ${Math.round(vitals.transferBytes / 1024)} KB`],
  ];
  return (
    <div className="grid grid-cols-2 gap-3 md:grid-cols-3">
      {cards.map(([key, label, value]) => (
        <div key={key} className="rounded-lg border p-3">
          <div className="text-xs text-muted-foreground">{label}</div>
          <div
            className={`text-lg font-semibold tabular-nums ${rating(key, vitals[key as keyof Vitals] as number | null)}`}
          >
            {value}
          </div>
        </div>
      ))}
    </div>
  );
}

function InsightItem({ insight }: { insight: Schemas["InsightSummary"] }) {
  return (
    <li className="flex gap-2 text-sm">
      {insight.severity === "fail" ? (
        <X className="mt-0.5 size-4 shrink-0 text-destructive" />
      ) : (
        <span className="mt-1.5 size-2 shrink-0 rounded-full bg-muted-foreground/40" />
      )}
      <div>
        <div className="font-medium">{insight.title}</div>
        <p className="text-muted-foreground">{insight.description}</p>
      </div>
    </li>
  );
}

/** Failing insights in full; the informative rest folded away. */
export function Insights({ insights }: { insights: Schemas["InsightSummary"][] }) {
  const failing = insights.filter((insight) => insight.severity === "fail");
  const notes = insights.filter((insight) => insight.severity !== "fail");
  return (
    <div className="flex flex-col gap-3">
      {failing.length === 0 ? (
        <p className="text-sm text-muted-foreground">Nothing DevTools would flag as a problem.</p>
      ) : (
        <ul className="flex flex-col gap-3">
          {failing.map((insight) => (
            <InsightItem key={insight.key} insight={insight} />
          ))}
        </ul>
      )}
      {notes.length > 0 && (
        <details className="text-sm">
          <summary className="cursor-pointer text-muted-foreground">{notes.length} more to look at</summary>
          <ul className="mt-3 flex flex-col gap-3">
            {notes.map((insight) => (
              <InsightItem key={insight.key} insight={insight} />
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}
