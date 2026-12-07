import { ChevronRight, FileCode } from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { Panel } from "#/components/app/page";
import { AuditReportLinks } from "#/components/app/run/audit";
import type { ReportArtifact } from "#/components/app/run/audit";
import { size } from "#/components/app/run/common";
import { StatStrip } from "#/components/app/stat";
import type { StatItem } from "#/components/app/stat";
import { count } from "#/lib/format";

type HeapSummary = Schemas["HeapSummary"];
type GrowingClass = Schemas["GrowingClassSummary"];

function signedBytes(bytes: number): string {
  if (bytes === 0) return "0 B";
  const sign = bytes > 0 ? "+" : "−";
  return `${sign}${size(Math.abs(bytes))}`;
}

function signedPercent(growthBytes: number, baselineBytes: number): string {
  if (baselineBytes <= 0) return "—";
  const pct = (growthBytes / baselineBytes) * 100;
  const sign = pct > 0 ? "+" : pct < 0 ? "−" : "";
  return `${sign}${Math.abs(pct).toFixed(1)}%`;
}

function GrowingClassRow({ entry, open, onToggle }: { entry: GrowingClass; open: boolean; onToggle: () => void }) {
  const hasPath = Boolean(entry.sampleRetainingPath) || (entry.dominators?.length ?? 0) > 0;
  return (
    <li>
      <button
        type="button"
        disabled={!hasPath}
        aria-expanded={hasPath ? open : undefined}
        onClick={hasPath ? onToggle : undefined}
        className={cn(
          "flex w-full items-center gap-3 px-4 py-2.5 text-left",
          hasPath &&
            "hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset",
        )}
      >
        <ChevronRight
          aria-hidden
          className={cn(
            "size-4 shrink-0 text-faint transition-transform",
            !hasPath && "opacity-0",
            open && "rotate-90",
          )}
        />
        <span className="min-w-0 flex-1 truncate font-mono type-meta font-medium" title={entry.name}>
          {entry.name}
        </span>
        <span className="type-meta text-muted-foreground tabular-nums whitespace-nowrap">
          {entry.countDelta >= 0 ? `+${count(entry.countDelta)}` : count(entry.countDelta)} objects
        </span>
        {entry.addedCount != null && entry.addedCount > 0 && (
          <span className="hidden type-meta text-faint tabular-nums sm:inline">({count(entry.addedCount)} added)</span>
        )}
        <span
          className={cn(
            "w-24 text-right font-mono type-meta font-medium tabular-nums whitespace-nowrap",
            entry.sizeDeltaBytes > 0 ? "text-bad-foreground" : "text-muted-foreground",
          )}
        >
          {signedBytes(entry.sizeDeltaBytes)}
        </span>
      </button>
      {open && hasPath && (
        <div className="flex flex-col gap-2.5 border-t bg-sunken/40 px-4 py-3 pl-11">
          {entry.sampleRetainingPath && (
            <div className="flex flex-col gap-1">
              <span className="type-label text-faint">Sample retaining path</span>
              <code className="block rounded-md border bg-card px-2.5 py-1.5 font-mono type-meta break-all">
                {entry.sampleRetainingPath}
              </code>
            </div>
          )}
          {(entry.dominators ?? []).length > 0 && (
            <div className="flex flex-col gap-1">
              <span className="type-label text-faint">Dominator chain</span>
              <ol className="flex flex-wrap items-center gap-1.5 font-mono type-meta text-muted-foreground">
                {(entry.dominators ?? []).map((dom, index) => (
                  <li key={index} className="inline-flex items-center gap-1.5">
                    {index > 0 && <span className="text-faint">→</span>}
                    <span className="rounded-sm border bg-card px-1.5 py-0.5 text-foreground">{dom}</span>
                  </li>
                ))}
              </ol>
            </div>
          )}
        </div>
      )}
    </li>
  );
}

/** Rich run detail panel for V8 heap regression checks. */
export function HeapRunPanel({ heap, artifacts }: { heap: HeapSummary; artifacts?: ReportArtifact[] }) {
  const growing = heap.topGrowingClasses ?? [];
  const [open, setOpen] = useState<string | undefined>(
    growing.find((c) => c.sampleRetainingPath || (c.dominators?.length ?? 0) > 0)?.name,
  );

  const growthPct = signedPercent(heap.growthBytes, heap.baselineBytes);
  const stats: StatItem[] = [
    {
      label: "Baseline heap",
      value: size(heap.baselineBytes),
      sub: heap.iterations != null ? `${heap.iterations} ${heap.iterations === 1 ? "iteration" : "iterations"}` : "",
    },
    {
      label: "Final heap",
      value: size(heap.finalBytes),
      sub: "",
    },
    {
      label: "Net growth",
      value: signedBytes(heap.growthBytes),
      sub: growthPct,
      tone: heap.growthBytes > 0 ? "warn" : undefined,
    },
    {
      label: "Detached DOM",
      value: count(heap.detachedDomCount),
      sub: heap.detachedDomBytes != null && heap.detachedDomBytes > 0 ? size(heap.detachedDomBytes) : "nodes",
      tone: heap.detachedDomCount > 0 ? "bad" : undefined,
    },
    {
      label: "Duplicate strings",
      value: size(heap.duplicateStringBytes),
      sub: "",
    },
  ];

  return (
    <div className="flex flex-col gap-4">
      <StatStrip items={stats} />

      <Panel className="overflow-hidden">
        <div className="flex items-center justify-between gap-2 border-b bg-sunken px-4 py-2.5">
          <h3 className="type-label text-muted-foreground">Top growing classes &amp; retaining paths</h3>
          <span className="type-meta text-faint tabular-nums">{growing.length}</span>
        </div>
        {growing.length === 0 ? (
          <p className="px-4 py-3 text-muted-foreground">No net growing classes recorded across iterations.</p>
        ) : (
          <ul className="divide-y">
            {growing.map((entry) => (
              <GrowingClassRow
                key={entry.name}
                entry={entry}
                open={open === entry.name}
                onToggle={() => setOpen(open === entry.name ? undefined : entry.name)}
              />
            ))}
          </ul>
        )}
      </Panel>

      {artifacts && artifacts.some((a) => !a.expired) && (
        <Panel className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="flex items-center gap-2 text-muted-foreground">
            <FileCode aria-hidden className="size-4 shrink-0" />
            <span className="type-meta">Heap diff report kept with this run</span>
          </div>
          <AuditReportLinks artifacts={artifacts} />
        </Panel>
      )}
    </div>
  );
}
