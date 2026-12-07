import { Minus, TriangleAlert } from "lucide-react";
import type { Schemas } from "#/api/client";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { Panel } from "#/components/app/page";
import { ToolCallResultsList } from "#/components/app/run/mcp";
import { StatStrip } from "#/components/app/stat";
import type { StatItem } from "#/components/app/stat";
import { Badge } from "#/components/ui/badge";
import { count } from "#/lib/format";

type WebmcpSummary = Schemas["WebmcpCheckSummary"];
type DiscoveredTool = Schemas["DiscoveredWebmcpTool"];

function boolBadge(label: string, value: boolean | null | undefined, warnWhenTrue = false) {
  if (value == null) {
    return (
      <Badge variant="outline" className="font-mono type-meta font-normal text-faint">
        {label}: unset
      </Badge>
    );
  }
  return (
    <Badge
      variant="outline"
      className={
        value && warnWhenTrue
          ? "border-warn/40 bg-warn-subtle font-mono type-meta font-normal text-warn-foreground"
          : value
            ? "border-ok/30 bg-ok-subtle font-mono type-meta font-normal text-ok-foreground"
            : "font-mono type-meta font-normal text-muted-foreground"
      }
    >
      {label}: {String(value)}
    </Badge>
  );
}

const TOOL_COLUMNS: Column<DiscoveredTool>[] = [
  {
    id: "name",
    header: "Tool",
    grow: true,
    cell: (tool) => (
      <div className="flex min-w-0 flex-col py-1.5">
        <span className="truncate font-mono type-meta font-medium" title={tool.name}>
          {tool.name}
        </span>
        {tool.description && (
          <span className="truncate type-meta text-muted-foreground" title={tool.description}>
            {tool.description}
          </span>
        )}
        {tool.frameUrl && (
          <span className="truncate font-mono type-meta text-faint" title={tool.frameUrl}>
            {tool.frameUrl}
          </span>
        )}
      </div>
    ),
  },
  {
    id: "annotations",
    header: "Annotations",
    width: "w-64",
    cell: (tool) => (
      <div className="flex flex-wrap gap-1.5 py-1">
        {boolBadge("readOnly", tool.readOnly)}
        {boolBadge("consequential", tool.consequential, true)}
      </div>
    ),
  },
  {
    id: "schema",
    header: "Schema SHA-256",
    align: "end",
    width: "w-36",
    hideBelow: "md",
    cell: (tool) =>
      tool.inputSchemaSha256 ? (
        <code className="font-mono type-meta text-muted-foreground" title={tool.inputSchemaSha256}>
          {tool.inputSchemaSha256.slice(0, 12)}…
        </code>
      ) : (
        <span className="text-faint">—</span>
      ),
  },
];

/** Rich run detail panel for WebMCP site contract checks. */
export function WebmcpRunPanel({ webmcp }: { webmcp: WebmcpSummary }) {
  const discovered = webmcp.discoveredTools ?? [];
  const missing = webmcp.missingTools ?? [];
  const mismatches = webmcp.annotationMismatches ?? [];
  const drifts = webmcp.schemaDrifts ?? [];
  const calls = webmcp.callResults ?? [];
  const failedCalls = calls.filter((c) => !c.passed).length;

  const stats: StatItem[] = [
    { label: "Discovered tools", value: count(discovered.length) },
    {
      label: "Missing tools",
      value: count(missing.length),
      tone: missing.length > 0 ? "bad" : undefined,
    },
    {
      label: "Annotation mismatches",
      value: count(mismatches.length),
      tone: mismatches.length > 0 ? "bad" : undefined,
    },
    {
      label: "Schema drifts",
      value: count(drifts.length),
      tone: drifts.length > 0 ? "bad" : undefined,
    },
    ...(calls.length > 0
      ? [
          {
            label: "Read-only calls",
            value: `${calls.length - failedCalls}/${calls.length}`,
            sub: failedCalls > 0 ? `${failedCalls} failed` : "all passed",
            tone: failedCalls > 0 ? ("bad" as const) : undefined,
          },
        ]
      : []),
  ];

  const hasIssues = missing.length > 0 || mismatches.length > 0 || drifts.length > 0;

  return (
    <div className="flex flex-col gap-4">
      <StatStrip items={stats} />

      {hasIssues && (
        <Panel className="overflow-hidden border-bad/40">
          <div className="flex items-center gap-2 border-b bg-sunken px-4 py-2.5">
            <TriangleAlert aria-hidden className="size-4 text-bad-foreground" />
            <h3 className="type-label text-foreground">Contract violations</h3>
          </div>
          <div className="flex flex-col gap-4 p-4">
            {missing.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <span className="type-label text-bad-foreground">Missing expected tools ({missing.length})</span>
                <ul className="flex flex-wrap gap-1.5">
                  {missing.map((name) => (
                    <li
                      key={name}
                      className="inline-flex items-center gap-1 rounded-sm border border-bad/30 bg-bad-subtle px-2 py-0.5 font-mono type-meta text-bad-foreground"
                    >
                      <Minus aria-hidden className="size-3" />
                      {name}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {mismatches.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <span className="type-label text-bad-foreground">Annotation mismatches ({mismatches.length})</span>
                <ul className="divide-y rounded-md border">
                  {mismatches.map((m, index) => (
                    <li
                      key={`${m.tool}-${m.field}-${index}`}
                      className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 font-mono type-meta"
                    >
                      <span>
                        <span className="font-medium text-foreground">{m.tool}</span>
                        <span className="text-muted-foreground">.{m.field}</span>
                      </span>
                      <span className="text-muted-foreground">
                        expected <strong className="text-foreground">{String(m.expected)}</strong>, got{" "}
                        <strong className="text-bad-foreground">{m.actual == null ? "unset" : String(m.actual)}</strong>
                      </span>
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {drifts.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <span className="type-label text-bad-foreground">Input schema drifts ({drifts.length})</span>
                <ul className="divide-y rounded-md border">
                  {drifts.map((drift, index) => (
                    <li key={`${drift.tool}-${index}`} className="flex flex-col gap-1 px-3 py-2 font-mono type-meta">
                      <span className="font-medium text-foreground">{drift.tool}</span>
                      <span className="break-all text-muted-foreground">
                        expected <span className="text-foreground">{drift.expectedSha256}</span>
                      </span>
                      <span className="break-all text-muted-foreground">
                        actual <span className="text-bad-foreground">{drift.actualSha256 ?? "missing"}</span>
                      </span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        </Panel>
      )}

      {discovered.length > 0 ? (
        <DataTable
          label="Discovered WebMCP tools"
          rows={discovered}
          rowKey={(tool) => `${tool.name}-${tool.frameUrl ?? ""}`}
          columns={TOOL_COLUMNS}
        />
      ) : (
        <Panel className="px-4 py-3 text-muted-foreground">No WebMCP tools were advertised by the page.</Panel>
      )}

      <ToolCallResultsList title="Read-only tool call results" results={calls} />
    </div>
  );
}
