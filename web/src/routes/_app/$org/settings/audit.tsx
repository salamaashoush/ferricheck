import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Download, ScrollText, X } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { apiKeysQuery, auditQuery, channelsQuery, dataControlsQuery, keys, membersQuery } from "#/api/queries";
import type { AuditFilter } from "#/api/queries";
import { DataTable, LoadMore } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { Toolbar } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/audit")({
  validateSearch: z.object({
    actor: z.string().optional(),
    action: z.string().optional(),
    target: z.string().optional(),
    from: z.string().optional(),
    to: z.string().optional(),
  }),
  staticData: { crumb: "Audit log" },
  head: () => ({ meta: [{ title: "Audit log · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Audit,
});

type Entry = Schemas["AuditEntry"];

const ALL = "all";

/** Action prefixes a person filters by; the API matches `prefix.*`. */
const ACTIONS: { value: string; label: string }[] = [
  { value: "auth.*", label: "Sign-in and account" },
  { value: "check.*", label: "Checks" },
  { value: "checks.*", label: "Deploys and batch runs" },
  { value: "incident.*", label: "Incidents" },
  { value: "channel.*", label: "Alert channels" },
  { value: "alert_route.*", label: "Alert routes" },
  { value: "escalation_policy.*", label: "Escalation policies" },
  { value: "notification.*", label: "Deliveries" },
  { value: "member.*", label: "Members" },
  { value: "api_key.*", label: "API keys" },
  { value: "secret.*", label: "Secrets" },
  { value: "location.*", label: "Locations" },
  { value: "runner.*", label: "Runners" },
  { value: "maintenance.*", label: "Maintenance" },
  { value: "status_page.*", label: "Status pages" },
  { value: "organization.*", label: "Organization and data" },
  { value: "draft.*", label: "AI drafts" },
  { value: "run.*", label: "AI diagnoses" },
  { value: "billing.*", label: "Billing" },
  { value: "trust_policy.*", label: "CI trust policies" },
  { value: "oidc.*", label: "CI token exchanges" },
  { value: "audit.*", label: "Audit exports" },
];

const METHODS: Record<string, string> = {
  session: "web",
  api_key: "API key",
  oidc: "CI token",
  mcp: "MCP",
  password: "password",
  github: "GitHub",
  google: "Google",
  system: "ferricheck",
};

function describe(value: unknown): string {
  if (value === null || value === undefined || value === "") return "none";
  if (typeof value === "string") return value;
  return JSON.stringify(value);
}

/** `name: Backups → Nightly backups` for each change, else the entry's own data. */
function details(entry: Entry): string {
  const data = (entry.data ?? {}) as Record<string, unknown>;
  const changes = data.changes as Record<string, { before: unknown; after: unknown }> | undefined;
  if (changes && Object.keys(changes).length > 0) {
    return Object.entries(changes)
      .map(([path, change]) => `${path}: ${describe(change.before)} → ${describe(change.after)}`)
      .join("; ");
  }
  const { changes: _ignored, ...rest } = data;
  return Object.keys(rest).length ? JSON.stringify(rest) : "";
}

/** A date input's value as the start (or the end) of that day in UTC. */
const dayStart = (day?: string) => (day ? `${day}T00:00:00Z` : undefined);
const dayEnd = (day?: string) =>
  day ? new Date(Date.parse(`${day}T00:00:00Z`) + 86_400_000).toISOString() : undefined;

function exportUrl(org: string, filter: AuditFilter): string {
  const query = new URLSearchParams(
    Object.entries(filter).filter((entry): entry is [string, string] => Boolean(entry[1])),
  ).toString();
  return `/api/v1/orgs/${org}/audit/export${query ? `?${query}` : ""}`;
}

function Audit() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const filter: AuditFilter = {
    actor: search.actor,
    action: search.action,
    target: search.target,
    from: dayStart(search.from),
    to: dayEnd(search.to),
  };
  const audit = useInfiniteQuery(auditQuery(org, filter));
  const members = useQuery(membersQuery(org));
  const apiKeys = useQuery(apiKeysQuery(org));
  const entries = audit.data?.pages.flatMap((page) => page.items);
  const [target, setTarget] = useState(search.target ?? "");
  const filtered = Object.values(search).some(Boolean);
  const set = (change: Partial<typeof search>) =>
    void navigate({ search: (previous) => ({ ...previous, ...change }), replace: true });

  const columns: Column<Entry>[] = [
    {
      id: "when",
      header: "When",
      cell: (e) => <Timestamp iso={e.createdAt} absolute className="text-muted-foreground" />,
    },
    {
      id: "who",
      header: "Who",
      cell: (e) => (
        <div className="flex min-w-0 flex-col">
          <span className="truncate">
            {e.actorKind === "system" ? "ferricheck" : (e.actorName ?? e.actorKey ?? "Unknown")}
          </span>
          <span className="truncate type-meta text-faint">
            {[METHODS[e.authMethod] ?? e.authMethod, e.mcpClient, e.actorKind === "api_key" ? undefined : e.actorEmail]
              .filter(Boolean)
              .join(" · ")}
          </span>
        </div>
      ),
    },
    { id: "action", header: "Action", cell: (e) => <span className="font-mono type-meta">{e.action}</span> },
    {
      id: "details",
      header: "Details",
      hideBelow: "md",
      grow: true,
      cell: (e) => (
        <div className="flex min-w-0 flex-col">
          {e.target && (
            <button
              type="button"
              className="truncate text-left font-mono type-meta text-link hover:underline"
              title="Show only this"
              onClick={() => {
                setTarget(e.target);
                set({ target: e.target });
              }}
            >
              {e.target}
            </button>
          )}
          <span className="truncate font-mono type-meta text-faint" title={details(e)}>
            {details(e)}
          </span>
        </div>
      ),
    },
    {
      id: "from",
      header: "From",
      hideBelow: "lg",
      cell: (e) => (
        <span className="font-mono type-meta text-faint" title={e.userAgent ?? undefined}>
          {e.ip ?? ""}
        </span>
      ),
    },
  ];

  return (
    <>
      <PageHeader
        title="Audit log"
        description="Who changed what, how they signed in and from where. Admins only."
        actions={
          <Button variant="outline" asChild>
            <a href={exportUrl(org, filter)} download>
              <Download /> Export JSON Lines
            </a>
          </Button>
        }
      />
      <SettingsCard
        id="log"
        title="Entries"
        description="Newest first. Filter by who, what, resource or day; the export takes the same filters."
        list={
          <DataTable
            bare
            label="Audit log"
            density="compact"
            rows={entries}
            loading={audit.isPending}
            error={audit.error && { message: audit.error.message }}
            onRetry={() => void audit.refetch()}
            rowKey={(e) => e.id}
            columns={columns}
            footer={
              entries && (
                <LoadMore
                  shown={entries.length}
                  hasMore={!!audit.hasNextPage}
                  loading={audit.isFetchingNextPage}
                  onLoad={() => void audit.fetchNextPage()}
                />
              )
            }
            empty={
              filtered ? (
                <EmptyState
                  icon={ScrollText}
                  title="Nothing matches"
                  description="Widen the range or clear a filter."
                />
              ) : (
                <EmptyState
                  icon={ScrollText}
                  title="Nothing recorded yet"
                  description="Sign-ins and changes to checks, alerts, members, keys and data appear here."
                />
              )
            }
          />
        }
      >
        <Toolbar
          end={
            filtered && (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => {
                  setTarget("");
                  void navigate({ search: {}, replace: true });
                }}
              >
                <X /> Clear filters
              </Button>
            )
          }
        >
          <Select value={search.actor ?? ALL} onValueChange={(v) => set({ actor: v === ALL ? undefined : v })}>
            <SelectTrigger aria-label="Who" className="w-full sm:w-40">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>Anyone</SelectItem>
              <SelectItem value="system">ferricheck itself</SelectItem>
              {members.data && members.data.length > 0 && (
                <SelectGroup>
                  <SelectLabel>Members</SelectLabel>
                  {members.data.map((m) => (
                    <SelectItem key={m.userId} value={m.userId}>
                      {m.name}
                    </SelectItem>
                  ))}
                </SelectGroup>
              )}
              {apiKeys.data && apiKeys.data.length > 0 && (
                <SelectGroup>
                  <SelectLabel>API keys</SelectLabel>
                  {apiKeys.data.map((k) => (
                    <SelectItem key={k.id} value={k.id}>
                      {k.name}
                    </SelectItem>
                  ))}
                </SelectGroup>
              )}
            </SelectContent>
          </Select>
          <Select value={search.action ?? ALL} onValueChange={(v) => set({ action: v === ALL ? undefined : v })}>
            <SelectTrigger aria-label="What" className="w-full sm:w-48">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={ALL}>Every action</SelectItem>
              {ACTIONS.map((a) => (
                <SelectItem key={a.value} value={a.value}>
                  {a.label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <form
            className="w-full sm:w-48"
            onSubmit={(event) => {
              event.preventDefault();
              set({ target: target.trim() || undefined });
            }}
          >
            <Input
              aria-label="Resource"
              placeholder="Resource id, then Enter"
              value={target}
              onChange={(event) => setTarget(event.target.value)}
              onBlur={() => set({ target: target.trim() || undefined })}
            />
          </form>
          <Input
            type="date"
            aria-label="From"
            className="w-full sm:w-36"
            value={search.from ?? ""}
            max={search.to}
            onChange={(event) => set({ from: event.target.value || undefined })}
          />
          <Input
            type="date"
            aria-label="Until"
            className="w-full sm:w-36"
            value={search.to ?? ""}
            min={search.from}
            onChange={(event) => set({ to: event.target.value || undefined })}
          />
        </Toolbar>
      </SettingsCard>
      <AuditRetention org={org} />
      <AuditStream org={org} />
    </>
  );
}

function AuditRetention({ org }: { org: string }) {
  const settings = useQuery(dataControlsQuery(org));
  if (!settings.data) return null;
  return <AuditRetentionCard org={org} settings={settings.data} />;
}

function AuditRetentionCard({ org, settings }: { org: string; settings: Schemas["DataSettings"] }) {
  const { controls, plan, effective } = settings;
  const { draft, setDraft, dirty, commit } = useDraft(String(controls.auditRetentionDays ?? ""));
  const save = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/data-controls", {
          params: { path: { org } },
          body: { ...controls, auditRetentionDays: draft.trim() === "" ? null : Number(draft) },
        }),
      ),
    {
      success: "Retention saved",
      invalidates: [[...keys.org(org), "data-controls"]],
      onSuccess: (saved) => commit(String(saved.controls.auditRetentionDays ?? "")),
      inline: true,
    },
  );
  return (
    <SettingsCard
      title="Retention"
      description={`Entries older than this are deleted every hour. Your plan keeps them at most ${plan.auditDays} days.`}
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Retention not saved"
    >
      <Field>
        <FieldLabel htmlFor="audit-days">Days to keep</FieldLabel>
        <div className="flex items-center gap-2">
          <Input
            id="audit-days"
            type="number"
            inputMode="numeric"
            min={1}
            max={plan.auditDays}
            placeholder={String(plan.auditDays)}
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            className="w-28"
          />
          <span className="text-muted-foreground">days</span>
        </div>
        <FieldDescription>Now {effective.auditDays} days. Leave blank for the plan's maximum.</FieldDescription>
      </Field>
    </SettingsCard>
  );
}

/** Webhooks subscribed to `audit.recorded` receive every entry as it is written. */
function AuditStream({ org }: { org: string }) {
  const channels = useQuery(channelsQuery(org));
  const toggle = useAction(
    ({ channel, on }: { channel: Schemas["Channel"]; on: boolean }) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/channels/{id}", {
          params: { path: { org, id: channel.id } },
          body: {
            events: (on
              ? [...channel.events, "audit.recorded"]
              : channel.events.filter((e) => e !== "audit.recorded")) as Schemas["WebhookEvent"][],
          },
        }),
      ),
    { invalidates: [[...keys.org(org), "channels"]] },
  );
  const webhooks = channels.data?.filter((c) => c.kind === "webhook") ?? [];
  return (
    <SettingsCard
      id="stream"
      title="Stream"
      description="Send every entry to a webhook as it is written: signed, retried for about two hours, and logged on the Alerts page like any delivery."
      list={
        <DataTable
          bare
          label="Audit stream"
          rows={channels.data ? webhooks : undefined}
          loading={channels.isPending}
          rowKey={(c) => c.id}
          empty={
            <EmptyState
              variant="inline"
              title="No webhooks."
              description={
                <>
                  Add one on the{" "}
                  <Link to="/$org/settings/alerts" params={{ org }} className="text-link hover:underline">
                    Alerts page
                  </Link>{" "}
                  to stream the log to a SIEM or log drain.
                </>
              }
            />
          }
          columns={[
            {
              id: "name",
              header: "Webhook",
              grow: true,
              cell: (c) => (
                <div className="flex min-w-0 flex-col">
                  <span className="truncate font-medium">{c.name}</span>
                  <span className="truncate type-meta text-faint">{c.summary}</span>
                </div>
              ),
            },
            {
              id: "stream",
              header: "Streams the log",
              cell: (c) => (
                <Switch
                  checked={c.events.includes("audit.recorded")}
                  disabled={!c.enabled || toggle.isPending}
                  onCheckedChange={(on) => toggle.mutate({ channel: c, on })}
                  aria-label={`Stream the audit log to ${c.name}`}
                />
              ),
            },
          ]}
        />
      }
    />
  );
}
