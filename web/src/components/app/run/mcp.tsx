import { Check, ChevronRight, Minus, Plus, TriangleAlert, X } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { KeyValue } from "#/components/app/key-value";
import { Panel } from "#/components/app/page";
import { Redacted } from "#/components/app/run/common";
import { AssertionTable } from "#/components/app/run/http";
import { StatusBadge } from "#/components/app/status";
import { Badge } from "#/components/ui/badge";
import { count, ms } from "#/lib/format";

type McpSummary = Schemas["McpCheckSummary"];
type ToolCallResult = Schemas["McpToolCallResult"] | Schemas["WebmcpCallResult"];

/** Expandable tool call results list shared by MCP and WebMCP run panels. */
export function ToolCallResultsList({ title, results }: { title: string; results: ToolCallResult[] }) {
  const firstFailed = results.findIndex((r) => !r.passed);
  const [open, setOpen] = useState<number | undefined>(firstFailed >= 0 ? firstFailed : undefined);

  if (results.length === 0) return null;

  return (
    <Panel className="overflow-hidden">
      <div className="flex items-center justify-between gap-2 border-b bg-sunken px-4 py-2.5">
        <h3 className="type-label text-muted-foreground">{title}</h3>
        <span className="type-meta text-faint tabular-nums">
          {results.filter((r) => r.passed).length} of {results.length} passed
        </span>
      </div>
      <ol className="divide-y">
        {results.map((call, index) => {
          const isOpen = open === index;
          return (
            <li key={`${call.name}-${index}`}>
              <button
                type="button"
                aria-expanded={isOpen}
                onClick={() => setOpen(isOpen ? undefined : index)}
                className="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
              >
                <ChevronRight
                  aria-hidden
                  className={cn("size-4 shrink-0 text-faint transition-transform", isOpen && "rotate-90")}
                />
                {call.passed ? (
                  <Check aria-label="Passed" className="size-4 shrink-0 text-ok-foreground" />
                ) : (
                  <X aria-label="Failed" className="size-4 shrink-0 text-bad-foreground" />
                )}
                <span className="min-w-0 flex-1 truncate font-mono type-meta font-medium">{call.name}</span>
                {call.isError && (
                  <Badge variant="outline" className="border-warn/40 text-warn-foreground">
                    isError
                  </Badge>
                )}
                <span className="type-meta text-faint tabular-nums">{ms(call.durationMs)}</span>
              </button>
              {isOpen && (
                <div className="flex flex-col gap-3 border-t bg-sunken/40 px-4 py-3">
                  {call.error && (
                    <p className="break-words text-bad-foreground">
                      <Redacted text={call.error} />
                    </p>
                  )}
                  {(call.assertions ?? []).length > 0 && <AssertionTable assertions={call.assertions ?? []} />}
                  {call.outputPreview && (
                    <div className="flex flex-col gap-1">
                      <span className="type-label text-faint">Output preview</span>
                      <pre className="max-h-64 overflow-auto rounded-md border bg-card px-3 py-2 font-mono type-meta leading-5 break-words whitespace-pre-wrap">
                        <Redacted text={call.outputPreview} />
                      </pre>
                    </div>
                  )}
                </div>
              )}
            </li>
          );
        })}
      </ol>
    </Panel>
  );
}

/** Rich run detail panel for Streamable-HTTP MCP server checks. */
export function McpRunPanel({ mcp }: { mcp: McpSummary }) {
  const missingTools = mcp.missingTools ?? [];
  const unexpectedTools = mcp.unexpectedTools ?? [];
  const callResults = mcp.callResults ?? [];
  const hasDrift = Boolean(mcp.schemaDrifted) || missingTools.length > 0 || unexpectedTools.length > 0;

  const serverLabel = [mcp.serverName, mcp.serverVersion].filter(Boolean).join(" ");

  return (
    <div className="flex flex-col gap-4">
      <Panel className="p-4">
        <KeyValue
          columns={2}
          items={[
            {
              label: "Server",
              value: serverLabel ? <span className="font-mono type-meta">{serverLabel}</span> : "Unknown",
            },
            {
              label: "Protocol",
              value: mcp.protocolVersion ? <span className="font-mono type-meta">{mcp.protocolVersion}</span> : "—",
            },
            {
              label: "Advertised tools",
              value: <span className="tabular-nums">{count(mcp.toolCount)}</span>,
            },
            {
              label: "OAuth discovery",
              value:
                mcp.oauthDiscovered === true ? (
                  <StatusBadge status="passed" label="Discovered (RFC 9728)" />
                ) : mcp.oauthDiscovered === false ? (
                  <StatusBadge status="failed" label="Discovery failed" />
                ) : (
                  <StatusBadge status="none" label="Not checked" />
                ),
            },
            {
              label: "Tools schema SHA-256",
              value: mcp.schemaSha256 ? (
                <div className="flex flex-wrap items-center gap-2">
                  <code className="font-mono type-meta break-all">{mcp.schemaSha256}</code>
                  {mcp.schemaDrifted ? (
                    <StatusBadge status="failed" label="Schema drifted" />
                  ) : (
                    <StatusBadge status="passed" label="Stable" />
                  )}
                </div>
              ) : (
                "—"
              ),
            },
          ]}
        />
      </Panel>

      {hasDrift && (
        <Panel className="overflow-hidden border-warn/40">
          <div className="flex items-center gap-2 border-b bg-sunken px-4 py-2.5">
            <TriangleAlert aria-hidden className="size-4 text-warn-foreground" />
            <h3 className="type-label text-foreground">Schema &amp; tool contract drift</h3>
          </div>
          <div className="flex flex-col gap-3 p-4">
            {mcp.schemaDrifted && (
              <p className="text-bad-foreground">
                The canonical SHA-256 digest of <code>tools/list</code> changed from the pinned baseline.
              </p>
            )}
            {missingTools.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <span className="type-label text-bad-foreground">Missing expected tools ({missingTools.length})</span>
                <ul className="flex flex-wrap gap-1.5">
                  {missingTools.map((tool) => (
                    <li
                      key={tool}
                      className="inline-flex items-center gap-1 rounded-sm border border-bad/30 bg-bad-subtle px-2 py-0.5 font-mono type-meta text-bad-foreground"
                    >
                      <Minus aria-hidden className="size-3" />
                      {tool}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {unexpectedTools.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <span className="type-label text-warn-foreground">
                  Added / unexpected tools ({unexpectedTools.length})
                </span>
                <ul className="flex flex-wrap gap-1.5">
                  {unexpectedTools.map((tool) => (
                    <li
                      key={tool}
                      className="inline-flex items-center gap-1 rounded-sm border border-warn/30 bg-warn-subtle px-2 py-0.5 font-mono type-meta text-warn-foreground"
                    >
                      <Plus aria-hidden className="size-3" />
                      {tool}
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        </Panel>
      )}

      <ToolCallResultsList title="Tool call assertions" results={callResults} />
    </div>
  );
}
