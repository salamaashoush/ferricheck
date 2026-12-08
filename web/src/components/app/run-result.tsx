import { Check, X } from "lucide-react";
import { Disclosure } from "#/components/app/disclosure";
import type { Schemas } from "#/api/client";
import { CodeBlock } from "#/components/app/code-block";
import { Body, contentTypeOf } from "#/components/app/run/http";
import { StatStrip } from "#/components/app/stat";
import type { StatItem } from "#/components/app/stat";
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
  const rows: { key: (typeof PHASES)[number]["key"]; label: string; color: string; value: number; left: number }[] = [];
  let offset = 0;
  for (const { key, label, color } of PHASES) {
    const value = timings[key] as number | null | undefined;
    if (value == null) continue;
    rows.push({ key, label, color, value, left: (offset / total) * 100 });
    offset += value;
  }
  return (
    <div className="flex flex-col gap-2">
      {rows.map(({ key, label, color, value, left }) => (
        <div key={key} className="grid grid-cols-[72px_1fr_56px] items-center gap-2">
          <span className="text-muted-foreground">{label}</span>
          <div className="relative h-1.5 rounded-full bg-muted">
            <div
              className={`absolute h-1.5 rounded-full ${color}`}
              style={{ left: `${left}%`, width: `${Math.max((value / total) * 100, 1)}%` }}
            />
          </div>
          <span className="text-right tabular-nums">{ms(value)}</span>
        </div>
      ))}
      <div className="grid grid-cols-[72px_1fr_56px] gap-2 border-t pt-2 font-medium">
        <span>Total</span>
        <span />
        <span className="text-right tabular-nums">{ms(timings.totalMs)}</span>
      </div>
    </div>
  );
}

function Mark({ passed }: { passed: boolean }) {
  return passed ? (
    <Check className="mt-0.5 size-4 shrink-0 text-ok-foreground" aria-label="Passed" />
  ) : (
    <X className="mt-0.5 size-4 shrink-0 text-bad-foreground" aria-label="Failed" />
  );
}

export function Assertions({ assertions }: { assertions: Schemas["AssertionResult"][] }) {
  return (
    <ul className="flex flex-col gap-1.5">
      {assertions.map((assertion, index) => (
        <li key={index} className="flex items-start gap-2">
          <Mark passed={assertion.passed} />
          <span className="min-w-0">
            <span className="font-medium">{assertion.source.replaceAll("_", " ")}</span>
            {assertion.property && <code className="mx-1 font-mono type-meta">{assertion.property}</code>}{" "}
            {assertion.comparison.replaceAll("_", " ")}{" "}
            {assertion.target && <code className="font-mono type-meta">{assertion.target}</code>}
            <span className="text-muted-foreground">
              , got{" "}
              {assertion.actual ? (
                <code className="font-mono type-meta break-all">{assertion.actual.slice(0, 80)}</code>
              ) : (
                "nothing"
              )}
            </span>
          </span>
        </li>
      ))}
    </ul>
  );
}

export function Tests({ tests }: { tests: Schemas["TestOutcome"][] }) {
  return (
    <ul className="flex flex-col gap-3">
      {tests.map((test, index) => (
        <li key={index} className="flex flex-col gap-1.5">
          <div className="flex items-start gap-2">
            <Mark passed={test.status === "passed"} />
            <span className="font-medium">{test.title}</span>
            <span className="ml-auto text-muted-foreground tabular-nums">{ms(test.durationMs)}</span>
          </div>
          {test.error && <CodeBlock code={test.error} wrap label="Copy error" />}
        </li>
      ))}
    </ul>
  );
}

/** A run's error message, as the runner reported it. */
export function FailureText({ children }: { children: string }) {
  return (
    <p className="rounded-lg border border-l-[3px] border-l-bad bg-card px-4 py-3 font-mono type-meta break-words whitespace-pre-wrap">
      {children}
    </p>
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
        <span className="text-muted-foreground tabular-nums">{ms(report.durationMs)}</span>
      </div>
      {report.error && <FailureText>{report.error}</FailureText>}
      {detail?.timings && <Timings timings={detail.timings} />}
      {detail?.webVitals && <VitalsStrip vitals={detail.webVitals} />}
      {detail?.assertions && detail.assertions.length > 0 && <Assertions assertions={detail.assertions} />}
      {detail?.tests && detail.tests.length > 0 && <Tests tests={detail.tests} />}
      {detail?.response && (
        <Disclosure label={`Response ${detail.response.status}`}>
          <Body body={detail.response.bodyPreview} contentType={contentTypeOf(detail.response.headers)} />
        </Disclosure>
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

function rating(key: string, value: number | null | undefined): "ok" | "warn" | "bad" | undefined {
  const bounds = RATING[key];
  if (value == null || !bounds) return undefined;
  if (value <= bounds[0]) return "ok";
  if (value <= bounds[1]) return "warn";
  return "bad";
}

const RATING_TEXT = { ok: "good", warn: "needs improvement", bad: "poor" } as const;

export function VitalsStrip({ vitals }: { vitals: Vitals }) {
  const item = (key: keyof Vitals & string, label: string, value: string): StatItem => {
    const tone = rating(key, vitals[key] as number | null);
    return { label, value, tone: tone === "ok" ? undefined : tone, sub: tone ? RATING_TEXT[tone] : "" };
  };
  return (
    <StatStrip
      items={[
        item("lcpMs", "LCP", ms(vitals.lcpMs)),
        item("fcpMs", "FCP", ms(vitals.fcpMs)),
        item("cls", "CLS", vitals.cls == null ? "—" : vitals.cls.toFixed(3)),
        item("ttfbMs", "TTFB", ms(vitals.ttfbMs)),
        { label: "Load", value: ms(vitals.loadMs), sub: "" },
        { label: "Requests", value: String(vitals.requests), sub: `${Math.round(vitals.transferBytes / 1024)} KB` },
      ]}
    />
  );
}

function InsightItem({ insight }: { insight: Schemas["InsightSummary"] }) {
  return (
    <li className="flex gap-2">
      {insight.severity === "fail" ? (
        <X className="mt-0.5 size-4 shrink-0 text-bad-foreground" aria-label="Problem" />
      ) : (
        <span aria-hidden className="mt-1.5 size-2 shrink-0 rounded-full bg-neutral" />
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
        <p className="text-muted-foreground">Nothing DevTools would flag as a problem.</p>
      ) : (
        <ul className="flex flex-col gap-3">
          {failing.map((insight) => (
            <InsightItem key={insight.key} insight={insight} />
          ))}
        </ul>
      )}
      {notes.length > 0 && (
        <Disclosure label={`${notes.length} more to look at`}>
          <ul className="mt-1 flex flex-col gap-3">
            {notes.map((insight) => (
              <InsightItem key={insight.key} insight={insight} />
            ))}
          </ul>
        </Disclosure>
      )}
    </div>
  );
}
