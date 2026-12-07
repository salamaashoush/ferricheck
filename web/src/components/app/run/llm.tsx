import type { Schemas } from "#/api/client";
import { Panel } from "#/components/app/page";
import { Redacted } from "#/components/app/run/common";
import { AssertionTable } from "#/components/app/run/http";
import { StatStrip } from "#/components/app/stat";
import type { StatItem } from "#/components/app/stat";
import { StatusBadge } from "#/components/app/status";
import { Badge } from "#/components/ui/badge";
import { count, ms } from "#/lib/format";

type LlmSummary = Schemas["LlmCheckSummary"];
type AssertionResult = Schemas["AssertionResult"];

/** Rich run detail panel for streaming LLM endpoint checks. */
export function LlmRunPanel({ llm, assertions }: { llm: LlmSummary; assertions?: AssertionResult[] }) {
  const stats: StatItem[] = [
    {
      label: "HTTP status",
      value: llm.status > 0 ? String(llm.status) : "—",
      tone: llm.status >= 400 || llm.status === 0 ? "bad" : undefined,
    },
    {
      label: "TTFT",
      value: ms(llm.ttftMs),
      sub: "time to first token",
    },
    {
      label: "Total latency",
      value: ms(llm.totalMs),
      sub: "",
    },
    {
      label: "Throughput",
      value: llm.tokensPerSec != null ? `${llm.tokensPerSec.toFixed(1)} tok/s` : "—",
      sub: `${count(llm.outputTokens)} output ${llm.outputTokens === 1 ? "token" : "tokens"}`,
    },
  ];

  return (
    <div className="flex flex-col gap-4">
      <StatStrip items={stats} />

      <Panel className="flex flex-wrap items-center gap-x-5 gap-y-2 px-4 py-3">
        <div className="flex items-center gap-2">
          <span className="type-label text-faint">Stream</span>
          {llm.stalled ? (
            <StatusBadge status="failed" label="Stalled" />
          ) : (
            <StatusBadge status="passed" label="Completed" />
          )}
        </div>

        {llm.schemaValid != null && (
          <div className="flex items-center gap-2">
            <span className="type-label text-faint">JSON Schema</span>
            {llm.schemaValid ? (
              <StatusBadge status="passed" label="Valid" />
            ) : (
              <StatusBadge status="failed" label="Invalid" />
            )}
          </div>
        )}

        {llm.finishReason && (
          <div className="flex items-center gap-2">
            <span className="type-label text-faint">Finish reason</span>
            <Badge variant="outline" className="font-mono type-meta font-normal">
              {llm.finishReason}
            </Badge>
          </div>
        )}
      </Panel>

      {assertions && assertions.length > 0 && <AssertionTable assertions={assertions} />}

      {llm.responsePreview && (
        <Panel className="overflow-hidden">
          <div className="flex items-center justify-between gap-2 border-b bg-sunken px-4 py-2.5">
            <h3 className="type-label text-muted-foreground">Response preview</h3>
            <span className="type-meta text-faint">Bounded excerpt</span>
          </div>
          <pre className="max-h-80 overflow-auto px-4 py-3 font-mono type-meta leading-5 break-words whitespace-pre-wrap">
            <Redacted text={llm.responsePreview} />
          </pre>
        </Panel>
      )}
    </div>
  );
}
