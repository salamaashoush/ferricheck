import { Link, Outlet } from "@tanstack/react-router";
import { useState } from "react";
import type { ReactNode } from "react";
import { BellOff, CircleCheck, Hand, ListChecks, MessageSquare, Pencil, Plus, Trash2, Zap } from "lucide-react";
import type { Schemas } from "#/api/client";
import {
  ChartLegend,
  LatencyChart,
  RunsChart,
  Sparkline,
  UptimeBars,
  latencyLegend,
  runsLegend,
} from "#/components/app/charts";
import type { Day } from "#/components/app/charts";
import { CodeBlock } from "#/components/app/code-block";
import { ConfirmDialog, FormDialog, Modal } from "#/components/app/dialog";
import { DataTable, LoadMore, SelectionBar, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection, useAppForm } from "#/components/app/form";
import { ActionBar } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { NetworkWaterfall, StepList } from "#/components/app/run/browser";
import { Differences, LocationResult, PhaseLegend, Verdict } from "#/components/app/run/common";
import { HopChain } from "#/components/app/run/http";
import { InlineSelect } from "#/components/app/inline-select";
import { KeyValue } from "#/components/app/key-value";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { DetailTabs } from "#/components/app/detail-tabs";
import { RadioCards } from "#/components/app/radio-cards";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton, TableSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { KindIcon, SEVERITIES, StatusBadge, StatusDot } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { Timeline } from "#/components/app/timeline";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { DateRangeFilter, FacetFilter, FilterBar } from "#/components/app/filter-bar";
import type { DayRange } from "#/components/app/filter-bar";
import { DetailSheet, SheetField, SheetFields } from "#/components/app/detail-sheet";
import { KindPicker } from "#/components/app/check-form/kind-picker";
import { Button } from "#/components/ui/button";
import { HOPS, NETWORK, SCRIPT, STEPS } from "./run-fixtures";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { Trail } from "#/components/app/trail";
import { Chrome } from "#/components/app/chrome";

function rng(seed: number) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

const START = Date.UTC(2026, 9, 16, 11);

const series: Schemas["Point"][] = (() => {
  const r = rng(3);
  return Array.from({ length: 48 }, (_, i) => {
    const spike = i > 42 ? (i - 42) * 260 : 0;
    const p50 = Math.round(170 + r() * 40 + spike * 0.5);
    const failures = i > 43 ? 2 + Math.floor(r() * 3) : r() > 0.94 ? 1 : 0;
    const degraded = i > 41 ? 1 : 0;
    return {
      at: new Date(START + i * 30 * 60_000).toISOString(),
      runs: 60,
      failures,
      degraded,
      flaky: 0,
      uptime: ((60 - failures) / 60) * 100,
      p50Ms: p50,
      p95Ms: Math.round(p50 * 1.9 + r() * 60 + spike),
    };
  });
})();

const days: Day[] = Array.from({ length: 90 }, (_, i) => ({
  day: new Date(Date.UTC(2026, 6, 20) + i * 86_400_000).toISOString().slice(0, 10),
  uptime: i < 6 ? null : i === 61 ? 91.2 : [40, 41, 88].includes(i) ? 99.1 : i === 89 ? 97.4 : 100,
  incidents: i === 61 || i === 89 ? 1 : 0,
}));

type Row = {
  id: string;
  name: string;
  kind: CheckKind;
  status: string;
  target: string;
  uptime: string;
  p95: string;
  last: string;
};

const ROWS: Row[] = [
  {
    id: "1",
    name: "Checkout API",
    kind: "http",
    status: "failing",
    target: "POST api.acme.com/v2/checkout",
    uptime: "97.42%",
    p95: "1.84 s",
    last: "12s ago",
  },
  {
    id: "2",
    name: "Nightly backup job",
    kind: "heartbeat",
    status: "failing",
    target: "every 24 hours",
    uptime: "0.0%",
    p95: "",
    last: "6h ago",
  },
  {
    id: "3",
    name: "Sign in flow",
    kind: "browser",
    status: "degraded",
    target: "app.acme.com/login",
    uptime: "100%",
    p95: "6.42 s",
    last: "3m ago",
  },
  {
    id: "4",
    name: "Marketing site",
    kind: "http",
    status: "passing",
    target: "GET www.acme.com",
    uptime: "100%",
    p95: "212 ms",
    last: "8s ago",
  },
  {
    id: "5",
    name: "Postgres primary",
    kind: "tcp",
    status: "passing",
    target: "db.internal.acme.com:5432",
    uptime: "99.98%",
    p95: "4 ms",
    last: "31s ago",
  },
  {
    id: "6",
    name: "Homepage vitals",
    kind: "performance",
    status: "paused",
    target: "www.acme.com, mobile",
    uptime: "100%",
    p95: "2.90 s",
    last: "2d ago",
  },
];

const COLUMNS: Column<Row>[] = [
  {
    id: "name",
    header: "Name",
    sortable: true,
    cell: (row) => (
      <div className="flex min-w-0 items-center gap-3">
        <StatusDot status={row.status} />
        <Link to="/_design" className={rowLink}>
          {row.name}
        </Link>
        <span className="hidden min-w-0 items-center gap-1.5 truncate font-mono type-meta text-faint lg:flex">
          <KindIcon kind={row.kind} className="size-3.5" />
          {row.target}
        </span>
      </div>
    ),
  },
  { id: "status", header: "Status", hideBelow: "sm", cell: (row) => <StatusBadge status={row.status} /> },
  { id: "uptime", header: "Uptime 24h", align: "end", sortable: true, cell: (row) => row.uptime },
  { id: "p95", header: "p95", align: "end", hideBelow: "md", cell: (row) => row.p95 },
  {
    id: "last",
    header: "Last run",
    align: "end",
    hideBelow: "md",
    cell: (row) => <span className="text-muted-foreground">{row.last}</span>,
  },
  {
    id: "actions",
    header: <span className="sr-only">Actions</span>,
    width: "w-10",
    cell: () => (
      <Button variant="ghost" size="icon-sm" aria-label="Run now" className={aboveRowLink}>
        <Zap />
      </Button>
    ),
  },
];

const COLOURS = [
  ["background", "foreground", "card", "sunken", "muted", "accent", "border", "border-strong", "input", "ring"],
  ["primary", "link", "muted-foreground", "faint-foreground", "destructive"],
  ["ok", "ok-foreground", "ok-subtle", "warn", "warn-foreground", "warn-subtle", "bad", "bad-foreground", "bad-subtle"],
  ["info", "info-foreground", "info-subtle", "neutral", "neutral-foreground", "uptime-ok", "uptime-none"],
  ["chart-1", "chart-2", "chart-3", "chart-4", "chart-5", "chart-grid"],
];

const TYPE = [
  ["type-title", "Checkout API"],
  ["type-card-title", "Organization name"],
  ["type-heading", "Recent runs"],
  ["type-subheading", "Conditions"],
  ["type-prose", "Opened when a check crosses its failure threshold, resolved when it recovers."],
  ["type-body", "Response time above 2 s in Frankfurt and Singapore."],
  ["type-label", "Uptime 24h"],
  ["type-meta", "12 seconds ago"],
  ["type-stat", "99.98%"],
];

function SettingsDemo() {
  const { draft, setDraft, dirty, commit } = useDraft("Acme");
  const [pending, setPending] = useState(false);
  const [plan, setPlan] = useState<"scopes" | "role">("scopes");
  return (
    <div className="max-w-[880px]">
      <SettingsCard
        title="Organization name"
        description="How the organization appears in alerts, emails and on status pages."
        hint="Use 100 characters at most."
        save={{
          dirty,
          pending,
          onSave: () => {
            setPending(true);
            setTimeout(() => {
              setPending(false);
              commit(draft);
            }, 600);
          },
        }}
      >
        <Field>
          <FieldLabel htmlFor="d-org-name" className="sr-only">
            Organization name
          </FieldLabel>
          <Input id="d-org-name" className="max-w-sm" value={draft} onChange={(e) => setDraft(e.target.value)} />
        </Field>
      </SettingsCard>
      <SettingsCard title="Access" description="Two to six exclusive options as tiles." hint="Changes apply at once.">
        <RadioCards
          legend="Access"
          hideLegend
          name="d-access"
          value={plan}
          onValueChange={setPlan}
          columns={2}
          options={[
            { value: "scopes", title: "Scopes", description: "Only the routes the scopes cover." },
            { value: "role", title: "Role", description: "Everything the role can do." },
          ]}
        />
      </SettingsCard>
      <SettingsCard
        tone="danger"
        title="Delete organization"
        description="Every check, run, artifact and incident goes with it."
        actions={
          <Button variant="destructive" size="sm">
            Delete organization
          </Button>
        }
      />
    </div>
  );
}

function DialogsDemo() {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  return (
    <Panel className="flex flex-wrap items-center gap-2 p-4">
      <Button onClick={() => setOpen(true)}>
        <Plus /> Invite member
      </Button>
      <FormDialog
        open={open}
        onOpenChange={setOpen}
        title="Invite a member"
        description="They get an email with a link that works for 7 days."
        submitLabel="Send invitation"
        errorTitle="Invitation not sent"
        submitDisabled={!name.trim()}
        onSubmit={() =>
          new Promise((resolve, reject) =>
            setTimeout(() => (name.includes("@") ? resolve(undefined) : reject(new Error("email is not valid"))), 600),
          )
        }
      >
        <Field>
          <FieldLabel htmlFor="d-invite">Email</FieldLabel>
          <Input
            id="d-invite"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="jordan@example.com"
          />
          <FieldDescription>Without an @ the demo fails, to show the inline error.</FieldDescription>
        </Field>
      </FormDialog>
      <Modal
        trigger={<Button variant="outline">Show details</Button>}
        title="Runner token"
        description="Content that is not a form uses the same frame with a Close."
      >
        <CodeBlock code="fcr_0123456789abcdef" wrap label="Copy" />
      </Modal>
      <ConfirmDialog
        title="Revoke GitHub Actions?"
        description="Anything using it stops working at once. This cannot be undone."
        action="Revoke key"
        onConfirm={() => new Promise((resolve) => setTimeout(resolve, 600))}
      >
        <Button variant="outline">Revoke key</Button>
      </ConfirmDialog>
    </Panel>
  );
}

function InlineDemo() {
  const [severity, setSeverity] = useState("major");
  const [assignee, setAssignee] = useState("none");
  return (
    <Panel className="p-4">
      <KeyValue
        items={[
          {
            label: "Severity",
            value: (
              <InlineSelect
                label="Severity"
                value={severity}
                onChange={setSeverity}
                options={SEVERITIES.map((option) => ({ ...option, icon: <StatusDot status={option.value} /> }))}
              />
            ),
          },
          {
            label: "Assignee",
            value: (
              <InlineSelect
                label="Assignee"
                value={assignee}
                onChange={setAssignee}
                options={[
                  { value: "none", label: "Nobody" },
                  { value: "salama", label: "Salama Ashoush" },
                ]}
              />
            ),
          },
        ]}
      />
    </Panel>
  );
}

function DateTimeDemo() {
  const form = useAppForm({ defaultValues: { startsAt: "2026-10-31T02:00", endsAt: "2026-10-31T04:30" } });
  return (
    <Panel className="grid gap-4 p-4 sm:grid-cols-2">
      <form.AppField name="startsAt">
        {(field) => <field.DateTimeField label="Starts" description="In Europe/Berlin." />}
      </form.AppField>
      <form.AppField name="endsAt">
        {(field) => <field.DateTimeField label="Ends" description="In Europe/Berlin, 2 h 30 min after it starts." />}
      </form.AppField>
    </Panel>
  );
}

function Block({ title, children, note }: { title: string; children: ReactNode; note?: string }) {
  return (
    <Section id={title.toLowerCase().replaceAll(" ", "-")} title={title} description={note}>
      {children}
    </Section>
  );
}

export function DesignReference() {
  return (
    <Chrome>
      <DesignReferencePage />
    </Chrome>
  );
}

function DesignReferencePage() {
  const [kinds, setKinds] = useState<string[]>(["http"]);
  const [days7, setDays7] = useState<DayRange>({});
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [sheet, setSheet] = useState<string>();
  const [status, setStatus] = useState("all");
  const [range, setRange] = useState("24h");
  const [query, setQuery] = useState("");
  return (
    <div className="min-h-svh">
      <header className="sticky top-0 z-(--z-header) flex h-14 items-center gap-3 border-b bg-background/90 px-4 backdrop-blur">
        <Trail
          crumbs={[
            { label: "Design reference", to: "/_design", id: "reference" },
            { label: "Checks", to: "/_design", id: "checks" },
            { label: "Checkout API", to: "/_design", id: "check" },
          ]}
        />
        <span className="hidden items-center gap-1.5 type-meta text-muted-foreground lg:flex">
          <span aria-hidden className="size-1.5 rounded-full bg-ok" />
          Live
        </span>
        <Button size="sm">
          <Plus /> Create
        </Button>
      </header>
      <Page>
        <PageHeader
          lead={<StatusDot status="failing" className="size-2.5" />}
          title="Checkout API"
          meta={[
            <StatusBadge key="s" status="failing" label="Failing in 2 of 3 locations" />,
            <>
              <KindIcon kind="http" /> HTTP
            </>,
            <span key="t" className="font-mono type-meta">
              POST api.acme.com/v2/checkout
            </span>,
            "every minute",
          ]}
          actions={
            <>
              <Button variant="outline">
                <Zap /> Run now
              </Button>
              <Button variant="outline">
                <Pencil /> Edit
              </Button>
              <Button>
                <Plus /> New check
              </Button>
            </>
          }
        />
        {/* Its own block, so the sticky tab bar lets go where the example ends. */}
        <div>
          <Section
            title="Performance"
            actions={
              <SegmentedControl
                label="Time range"
                value={range}
                onChange={setRange}
                size="sm"
                items={["24h", "7d", "30d", "90d"].map((value) => ({ value, label: value }))}
              />
            }
          >
            <StatStrip
              items={[
                { label: "Uptime", value: "98.41%", tone: "bad", sub: "23 failed runs" },
                { label: "p50", value: "212 ms", sub: "average 240 ms" },
                { label: "p95", value: "1.84 s", sub: "p99 2.90 s" },
                { label: "Runs", value: "4,320", sub: "12 degraded" },
              ]}
            />
          </Section>
          <DetailTabs
            label="Check"
            tabs={[
              { label: "Runs", to: "/_design" },
              { label: "Locations", to: "/_design/locations", count: 3 },
              { label: "Definition", to: "/_design/definition" },
              { label: "Tests", to: "/_design", hidden: true },
            ]}
          >
            <Outlet />
          </DetailTabs>
        </div>

        <Block title="Inline alerts" note="One per page-level condition, never for field errors.">
          <div className="flex flex-col gap-2">
            <InlineAlert
              tone="bad"
              title="Incident open for 14 min"
              action={
                <Link to="/_design" className="font-medium text-link">
                  View incident
                </Link>
              }
            >
              Response time above 2 s in Frankfurt and Singapore.
            </InlineAlert>
            <InlineAlert tone="warn" title="Alerts muted until Oct 18, 09:00">
              The check keeps running; nobody is notified.
            </InlineAlert>
            <InlineAlert tone="info" title="Maintenance window active">
              Database upgrade, until 04:00.
            </InlineAlert>
            <InlineAlert tone="ok" title="Recovered">
              Passing in every location since 10:52.
            </InlineAlert>
          </div>
        </Block>

        <Block title="Stats">
          <StatStrip
            items={[
              { label: "Uptime", value: "97.42%", sub: "37 min of failures", tone: "bad" },
              {
                label: "p50",
                value: "196 ms",
                sub: "+12 ms vs previous 24h",
                aside: <Sparkline values={series.map((p) => p.p50Ms)} />,
              },
              { label: "p95", value: "1.84 s", sub: "degraded above 1.50 s", tone: "warn" },
              { label: "Runs", value: "4,320", sub: "111 failed" },
            ]}
          />
          <div className="mt-3">
            <StatStrip
              items={[
                { label: "Uptime", value: "100%", sub: "0 failed runs" },
                { label: "p50", value: "1 ms", sub: "average 0 ms" },
                { label: "p95", value: "2 ms", sub: "p99 2 ms" },
                { label: "Runs", value: "303", sub: "0 degraded" },
                { label: "Flaky", value: "0.0%", sub: "five stats: the last row is shared, never left with a hole" },
              ]}
            />
          </div>
          <div className="mt-3">
            <StatStrip
              loading
              items={[
                { label: "Uptime", value: "", sub: "" },
                { label: "p50", value: "", sub: "" },
                { label: "p95", value: "", sub: "" },
                { label: "Runs", value: "", sub: "" },
              ]}
            />
          </div>
        </Block>

        <Block title="Charts">
          <div className="grid gap-6 lg:grid-cols-2">
            <div>
              <div className="mb-2 flex items-center justify-between">
                <span className="type-label text-muted-foreground">Response time</span>
                <ChartLegend items={latencyLegend(1500)} />
              </div>
              <Panel className="px-2 pt-3 pb-1">
                <LatencyChart series={series} budget={1500} />
              </Panel>
            </div>
            <div>
              <div className="mb-2 flex items-center justify-between">
                <span className="type-label text-muted-foreground">Runs</span>
                <ChartLegend items={runsLegend()} />
              </div>
              <Panel className="px-2 pt-3 pb-1">
                <RunsChart series={series} />
              </Panel>
            </div>
            <div>
              <div className="mb-2 flex items-center justify-between">
                <span className="type-label text-muted-foreground">Response time, a few milliseconds</span>
                <ChartLegend items={latencyLegend()} />
              </div>
              <Panel className="px-2 pt-3 pb-1">
                <LatencyChart series={series.map((point) => ({ ...point, p50Ms: 1, p95Ms: 2 }))} />
              </Panel>
            </div>
          </div>
        </Block>

        <Block title="Uptime bars" note="Healthy days stay quiet; degraded and failing days carry the colour.">
          <Panel className="flex flex-col gap-4 p-4">
            <UptimeBars days={days} />
            <div className="flex justify-between type-meta text-faint">
              <span>90 days ago</span>
              <span>Today</span>
            </div>
            <UptimeBars days={days.slice(-30)} size="compact" />
          </Panel>
        </Block>

        <Block
          title="Filter bar and data table"
          note="Status segment, search, a chip per facet and one date range; the table straight under it, one line per cell."
        >
          <FilterBar
            active={kinds.length > 0 ? 1 : 0}
            onClear={() => setKinds([])}
            end={<Button variant="outline">Export</Button>}
          >
            <SegmentedControl
              label="Status"
              value={status}
              onChange={setStatus}
              items={[
                { value: "all", label: "All", count: 6 },
                { value: "failing", label: "Failing", count: 2, tone: "bad" },
                { value: "degraded", label: "Degraded", count: 1, tone: "warn" },
                { value: "passing", label: "Passing", count: 2, tone: "ok" },
                { value: "paused", label: "Paused", count: 1, tone: "neutral" },
              ]}
            />
            <SearchField value={query} onChange={setQuery} placeholder="Search checks" />
            <FacetFilter
              title="Kind"
              options={[
                { value: "http", label: "HTTP", count: 4 },
                { value: "browser", label: "Browser", count: 2 },
              ]}
              value={kinds}
              onChange={setKinds}
            />
            <DateRangeFilter value={days7} onChange={setDays7} />
          </FilterBar>
          <DataTable
            label="Checks"
            columns={COLUMNS}
            rows={ROWS}
            rowKey={(row) => row.id}
            sort={{ id: "uptime", desc: false }}
            onSort={() => undefined}
            selection={{ selected, onChange: setSelected }}
            activeKey={sheet}
            footer={<LoadMore shown={25} hasMore onLoad={() => undefined} />}
          />
          <SelectionBar
            label="Selected checks"
            count={selected.size}
            noun={["check", "checks"]}
            onClear={() => setSelected(new Set())}
          >
            <Button size="sm" variant="outline">
              <Zap /> Run now
            </Button>
            <Button size="sm" variant="outline" onClick={() => setSheet(ROWS[0]?.id)}>
              Open in a sheet
            </Button>
          </SelectionBar>
          <DetailSheet
            open={sheet !== undefined}
            onOpenChange={(open) => !open && setSheet(undefined)}
            title="Changed check"
            description="Oct 29, 2026, 1:35:02 PM GMT+3"
            onNext={() => undefined}
            footer={
              <Button variant="outline" size="sm">
                Show only this resource
              </Button>
            }
          >
            <SheetFields>
              <SheetField label="Actor">Jordan Lee</SheetField>
              <SheetField label="Action">
                <code className="font-mono type-meta">check.updated</code>
              </SheetField>
              <SheetField label="Resource">Checkout API</SheetField>
            </SheetFields>
          </DetailSheet>
          <div className="mt-4 grid gap-4 lg:grid-cols-2">
            <DataTable
              label="Checks loading"
              columns={COLUMNS.slice(0, 3)}
              rows={undefined}
              loading
              rowKey={(row) => row.id}
              skeletonRows={3}
            />
            <DataTable
              label="Checks"
              columns={COLUMNS}
              rows={[]}
              rowKey={(row) => row.id}
              empty={
                <EmptyState
                  icon={ListChecks}
                  title={`No checks match "api"`}
                  description="Clear the filters to see every check."
                  action={
                    <Button variant="outline" size="sm">
                      Clear filters
                    </Button>
                  }
                />
              }
            />
          </div>
          <div className="mt-4">
            <DataTable
              label="Runs"
              columns={COLUMNS.slice(0, 3)}
              rows={undefined}
              rowKey={(row) => row.id}
              error={{ message: "The server answered 502 Bad Gateway. Request ID 01a14978-35b3." }}
              onRetry={() => undefined}
            />
          </div>
        </Block>

        <Block title="Status">
          <Panel className="flex flex-wrap gap-x-6 gap-y-3 p-4">
            {[
              "passing",
              "degraded",
              "failing",
              "paused",
              "pending",
              "open",
              "acknowledged",
              "resolved",
              "passed",
              "failed",
              "exploring",
            ].map((s) => (
              <StatusBadge key={s} status={s} />
            ))}
          </Panel>
        </Block>

        <Block title="Empty states">
          <div className="grid gap-4 lg:grid-cols-2">
            <Panel>
              <EmptyState
                icon={ListChecks}
                title="No checks yet"
                description="Create one to start monitoring a URL, an API or a sign-in flow."
                action={
                  <Button>
                    <Plus /> Create check
                  </Button>
                }
              />
            </Panel>
            <Panel>
              <EmptyState
                variant="inline"
                title="No alert channels."
                description="Incidents still open, but nobody hears about them."
                action={
                  <Button variant="outline" size="sm">
                    Add channel
                  </Button>
                }
              />
            </Panel>
          </div>
        </Block>

        <Block title="Key value, code, timeline">
          <div className="grid gap-6 lg:grid-cols-2">
            <Panel className="p-4">
              <KeyValue
                columns={2}
                items={[
                  { label: "Started", value: "Oct 17, 2026, 10:46:12" },
                  { label: "Location", value: "Frankfurt" },
                  { label: "Duration", value: <span className="tabular-nums">2.31 s</span> },
                  { label: "Run ID", value: <span className="font-mono type-meta">01a14978-35b3-76b2-b051</span> },
                  { label: "Relative", value: <Timestamp iso="2026-10-17T10:46:12Z" /> },
                  { label: "Ongoing for", value: <Elapsed from="2026-10-17T10:32:00Z" /> },
                ]}
              />
              <CodeBlock className="mt-4" code={"curl -fsS --retry 3 https://ferricheck.example.com/ping/8f3a1c"} />
            </Panel>
            <Panel className="p-4">
              <Timeline
                events={[
                  {
                    id: "1",
                    icon: CircleCheck,
                    tone: "ok",
                    title: (
                      <>
                        <span className="font-medium">ferricheck</span> resolved
                      </>
                    ),
                    at: "2026-10-17T10:58:00Z",
                  },
                  {
                    id: "2",
                    icon: MessageSquare,
                    title: (
                      <>
                        <span className="font-medium">Salama</span> commented
                      </>
                    ),
                    at: "2026-10-17T10:50:00Z",
                    body: "Rolled back the route table change.",
                  },
                  {
                    id: "3",
                    icon: Hand,
                    tone: "warn",
                    title: (
                      <>
                        <span className="font-medium">Salama</span> acknowledged
                      </>
                    ),
                    at: "2026-10-17T10:41:00Z",
                  },
                  {
                    id: "4",
                    icon: BellOff,
                    tone: "bad",
                    title: (
                      <>
                        <span className="font-medium">ferricheck</span> opened the incident
                      </>
                    ),
                    at: "2026-10-17T10:32:00Z",
                    body: "Expected status code is less than 400, got 404",
                  },
                ]}
              />
            </Panel>
          </div>
        </Block>

        <Block
          title="Run detail"
          note="The verdict, the comparison, steps, the waterfall and an HTTP check's requests; secrets show as named pills."
        >
          <div className="flex flex-col gap-4">
            <Verdict
              tone="bad"
              title="Step 2, check out: getByText('Order confirmed') was not visible after 5.00 s."
              lines={[
                "The page showed the heading “Thank you for your order!” instead.",
                "Failing at Frankfurt since 03:12, 3 runs in a row. Last passed at 03:08, in 1.84 s.",
              ]}
              footer={
                <>
                  <LocationResult name="Frankfurt" status="failed" />
                  <LocationResult name="Virginia" status="passed" />
                </>
              }
            />
            <Verdict tone="ok" title="Passed in 1.84 s." />
            <Differences
              items={[
                { kind: "changed", text: "Step 2, check out, failed after 5.23 s. It passed in 190 ms last time." },
                { kind: "added", tone: "warn", text: "New request GET https://shop.example.com/api/cart" },
                { kind: "same", text: "Step 1 (242 ms, was 249 ms) passed as before." },
              ]}
            />
            <StepList
              steps={STEPS}
              network={NETWORK}
              script={SCRIPT}
              selected="test.step@1"
              onSelect={() => {}}
              frameUrl={() => ""}
            />
            <NetworkWaterfall entries={NETWORK} filter="all" />
            <PhaseLegend />
            <HopChain hops={HOPS} reference={[{ label: "Last pass", ms: 115 }]} />
          </div>
        </Block>

        <Block title="Controls">
          <Panel className="flex flex-col gap-4 p-4">
            <div className="flex flex-wrap items-center gap-2">
              <Button>Create check</Button>
              <Button variant="outline">Run now</Button>
              <Button variant="secondary">Secondary</Button>
              <Button variant="ghost">Ghost</Button>
              <Button variant="link">Link</Button>
              <ConfirmDialog
                title="Delete Checkout API?"
                description="Its runs, incidents and artifacts are deleted with it."
                action="Delete check"
                onConfirm={() => undefined}
              >
                <Button variant="destructive">
                  <Trash2 /> Delete check
                </Button>
              </ConfirmDialog>
              <Button disabled>Disabled</Button>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Input className="w-56" placeholder="https://" aria-label="URL" />
              <Button>Same height</Button>
              <Button size="sm" variant="outline">
                Small
              </Button>
              <Button size="icon" variant="outline" aria-label="Edit">
                <Pencil />
              </Button>
            </div>
          </Panel>
        </Block>

        <Block
          title="Edited in place, dates and times"
          note="InlineSelect saves on change; DateTimeField says its zone."
        >
          <div className="grid gap-6 lg:grid-cols-2">
            <InlineDemo />
            <DateTimeDemo />
          </div>
        </Block>

        <Block title="Settings card" note="One setting or a small group, with its own save in the footer.">
          <SettingsDemo />
        </Block>

        <Block title="Dialogs" note="One modal frame: header, scrolling body, footer strip with Cancel first.">
          <DialogsDemo />
        </Block>

        <Block
          title="New check: kind first"
          note="Three families of three, each a link; the form after it is one 720px column with a section index."
        >
          <KindPicker org="acme" project="storefront" />
        </Block>

        <Block title="Form section and action bar">
          <>
            <FormSection
              title="Organization"
              description="Names in alerts and the address of every page."
              actions={<Button size="sm">Save</Button>}
            >
              <Field>
                <FieldLabel htmlFor="d-name">Name</FieldLabel>
                <Input id="d-name" defaultValue="Acme" />
              </Field>
              <Field>
                <FieldLabel htmlFor="d-slug">URL</FieldLabel>
                <Input id="d-slug" defaultValue="acme" />
                <FieldDescription>Links in alerts and bookmarks change with it.</FieldDescription>
              </Field>
              <Field orientation="horizontal" className="justify-between">
                <FieldLabel htmlFor="d-digest">Weekly digest</FieldLabel>
                <Switch id="d-digest" defaultChecked />
              </Field>
            </FormSection>
            <FormSection
              tone="bad"
              title="Delete organization"
              description="Every check, run, artifact and incident goes with it."
              actions={
                <ConfirmDialog
                  title="Delete Acme?"
                  description="This cannot be undone."
                  action="Delete organization"
                  confirmText="acme"
                  onConfirm={() => undefined}
                >
                  <Button variant="destructive" size="sm">
                    Delete organization
                  </Button>
                </ConfirmDialog>
              }
            >
              <p className="text-muted-foreground">Export anything you need first; there is no undo.</p>
            </FormSection>
          </>
          <ActionBar note="Unsaved changes">
            <Button variant="outline">Cancel</Button>
            <Button>Save check</Button>
          </ActionBar>
        </Block>

        <Block
          title="Collapsible form sections"
          note="Opt-in collapse with summary chips while closed; sections with validation errors auto-expand and carry a badge when collapsed."
        >
          <FormSection
            collapsible
            defaultOpen
            title="Request"
            description="Target address and method for each run."
            summary={["GET", "https://api.acme.com/health", "10 s timeout"]}
          >
            <Field>
              <FieldLabel htmlFor="d-req-url">URL</FieldLabel>
              <Input id="d-req-url" defaultValue="https://api.acme.com/health" />
            </Field>
          </FormSection>
          <FormSection
            collapsible
            defaultOpen={false}
            title="Schedule"
            description="How often the check runs and from which locations."
            summary={["Every 1 min", "Frankfurt, Virginia", "2 retries"]}
          >
            <Field>
              <FieldLabel htmlFor="d-sched-interval">Interval</FieldLabel>
              <Input id="d-sched-interval" defaultValue="Every 1 min" />
            </Field>
          </FormSection>
          <FormSection
            collapsible
            defaultOpen={false}
            invalid={2}
            title="Assertions"
            description="Conditions every response must satisfy."
            summary={["Status < 400", "Body contains ok"]}
          >
            <Field>
              <FieldLabel htmlFor="d-assert-status">Expected status</FieldLabel>
              <Input id="d-assert-status" defaultValue="200" aria-invalid />
            </Field>
          </FormSection>
        </Block>

        <Block title="Type">
          <Panel className="flex flex-col gap-3 p-4">
            {TYPE.map(([cls, sample]) => (
              <div key={cls} className="flex items-baseline gap-6">
                <span className="w-28 shrink-0 font-mono type-meta text-faint">{cls}</span>
                <span className={cls}>{sample}</span>
              </div>
            ))}
          </Panel>
        </Block>

        <Block title="Colour" note="Contrast for every pair is checked by bun run contrast.">
          <div className="flex flex-col gap-3">
            {COLOURS.map((row, i) => (
              <div key={i} className="flex flex-wrap gap-3">
                {row.map((name) => (
                  <div key={name} className="w-32">
                    <div className="h-10 rounded-md border" style={{ background: `var(--${name})` }} />
                    <div className="mt-1 font-mono type-meta text-faint">{name}</div>
                  </div>
                ))}
              </div>
            ))}
          </div>
        </Block>

        <Block title="Skeletons" note="Each template's pendingComponent, shown after 200 ms.">
          <TableSkeleton rows={3} />
          <div className="mt-4 overflow-hidden rounded-lg border">
            <PageSkeleton template="detail" />
          </div>
        </Block>
      </Page>
    </div>
  );
}
