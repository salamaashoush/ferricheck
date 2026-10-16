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
