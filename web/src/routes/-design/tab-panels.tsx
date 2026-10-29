import { CodeBlock } from "#/components/app/code-block";
import { DataTable } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { StatusBadge } from "#/components/app/status";
import { SegmentedControl } from "#/components/app/toolbar";
import { useState } from "react";

const RUNS = [
  { id: "r1", status: "failed", location: "Frankfurt", duration: "2.04 s", at: "1 minute ago" },
  { id: "r2", status: "passed", location: "Singapore", duration: "214 ms", at: "1 minute ago" },
  { id: "r3", status: "passed", location: "Virginia", duration: "198 ms", at: "1 minute ago" },
  { id: "r4", status: "degraded", location: "Frankfurt", duration: "1.21 s", at: "2 minutes ago" },
];

export function RunsPanel() {
  const [filter, setFilter] = useState("all");
  return (
    <>
      <PanelToolbar description="Every result, newest first. A run opens with what failed and the evidence for it.">
        <SegmentedControl
          label="Runs"
          size="sm"
          value={filter}
          onChange={setFilter}
          items={[
            { value: "all", label: "All" },
            { value: "failures", label: "Failures" },
            { value: "flaky", label: "Flaky" },
          ]}
        />
      </PanelToolbar>
      <DataTable
        label="Runs"
        density="compact"
        rows={filter === "failures" ? RUNS.filter((run) => run.status === "failed") : RUNS}
        rowKey={(run) => run.id}
        columns={[
          { id: "status", header: "Status", width: "w-28", cell: (run) => <StatusBadge status={run.status} /> },
          { id: "location", header: "Location", grow: true, cell: (run) => run.location },
          { id: "duration", header: "Duration", align: "end", cell: (run) => run.duration },
          { id: "at", header: "Started", align: "end", cell: (run) => run.at },
        ]}
      />
    </>
  );
}

export function LocationsPanel() {
  return (
    <>
      <PanelToolbar description="Where the check runs, with uptime and p95 over the last 24 hours." />
      <DataTable
        label="Locations"
        rows={[
          { id: "fra", name: "Frankfurt", status: "failing", uptime: "96.10%" },
          { id: "sin", name: "Singapore", status: "passing", uptime: "100%" },
          { id: "iad", name: "Virginia", status: "passing", uptime: "99.93%" },
        ]}
        rowKey={(row) => row.id}
        columns={[
          {
            id: "name",
            header: "Location",
            grow: true,
            cell: (row) => <span className="font-medium">{row.name}</span>,
          },
          { id: "status", header: "Status", cell: (row) => <StatusBadge status={row.status} /> },
          { id: "uptime", header: "Uptime", align: "end", cell: (row) => row.uptime },
        ]}
      />
    </>
  );
}

export function DefinitionPanel() {
  return (
    <>
      <PanelToolbar description="What the check does, as saved in version 7." />
      <CodeBlock code={"POST https://api.acme.com/v2/checkout\nexpect status < 400\nexpect p95 < 2 s"} label="Copy" />
    </>
  );
}
