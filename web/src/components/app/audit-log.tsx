import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { useInfiniteQuery, useQuery } from "@tanstack/react-query";
import { Bot, Download, ScrollText, X } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { apiKeysQuery, auditQuery, channelsQuery, keys, membersQuery, projectsQuery } from "#/api/queries";
import type { AuditFilter } from "#/api/queries";
import { ACTION_GROUPS, METHODS, actionLabel, actorName, changes, useTargetNames } from "#/components/app/audit";
import type { AuditEntry, ResolvedTarget } from "#/components/app/audit";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { DetailSheet, SheetField, SheetFields } from "#/components/app/detail-sheet";
import { EmptyState } from "#/components/app/empty-state";
import { DateRangeFilter, FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { initials } from "#/components/app/nav";
import { useAction } from "#/hooks/use-action";
import { exact, stamp } from "#/lib/format";
import { Button } from "#/components/ui/button";
import { Switch } from "#/components/ui/switch";
import { parseDay } from "#/lib/search";
import type { AuditSearch } from "#/lib/search";

/** The first moment of a day in the viewer's zone, or of the day after it. */
function dayBound(day: string | undefined, after = false): string | undefined {
  const date = parseDay(day);
  if (!date) return undefined;
  if (after) date.setDate(date.getDate() + 1);
  return date.toISOString();
}

function exportUrl(org: string, project: string | null, filter: AuditFilter, projects: readonly string[]): string {
  const query = new URLSearchParams([
    ...Object.entries(filter).filter((entry): entry is [string, string] => Boolean(entry[1])),
    ...projects.map((slug): [string, string] => ["project", slug]),
  ]).toString();
  const base = project ? `/api/v1/orgs/${org}/projects/${project}/audit` : `/api/v1/orgs/${org}/audit`;
  return `${base}/export${query ? `?${query}` : ""}`;
}

function Actor({ entry }: { entry: AuditEntry }) {
  const name = actorName(entry);
  return (
    <span className="flex min-w-0 items-center gap-2">
      <span
        aria-hidden
        className="flex size-6 shrink-0 items-center justify-center rounded-full bg-muted type-label text-muted-foreground"
      >
        {entry.actorKind === "system" || entry.actorKind === "agent" ? <Bot className="size-3" /> : initials(name)}
      </span>
      <Truncate>{name}</Truncate>
    </span>
  );
}

function Target({ org, target }: { org: string; target: ResolvedTarget }) {
  if (!target.label) return null;
  return target.route ? (
    <Link
      to={target.route.to}
      params={{ org, ...target.route.params }}
      search={target.route.search}
      className={`block truncate text-link hover:underline ${aboveRowLink}`}
    >
      {target.label}
    </Link>
  ) : (
    <Truncate className="text-muted-foreground">{target.label}</Truncate>
  );
}

/**
 * The audit log, newest first, with its filters in the page's search: the
 * organization's, or with `project` that project's entries alone.
 */
export function AuditLog({
  org,
  project = null,
  search,
  onSearch,
  description,
}: {
  org: string;
  project?: string | null;
  search: AuditSearch;
  onSearch: (next: AuditSearch) => void;
  description: ReactNode;
}) {
  const filter: AuditFilter = {
    actor: search.actor,
    action: search.action,
    target: search.target,
    from: dayBound(search.from),
    to: dayBound(search.to ?? search.from, true),
  };
  const facet = project ? [] : (search.project ?? []);
  const audit = useInfiniteQuery(auditQuery(org, filter, project, facet));
  const members = useQuery(membersQuery(org));
  const projects = useQuery({ ...projectsQuery(org), enabled: !project });
  const apiKeys = useQuery(apiKeysQuery(org));
  const entries = audit.data?.pages.flatMap((page) => page.items);
  const resolve = useTargetNames(org, entries ?? []);
  const active = [search.actor, search.action, search.target, search.from || search.to, facet.length].filter(
    Boolean,
  ).length;
  const projectName = new Map((projects.data ?? []).map((p) => [p.slug, p.name]));
  const set = (change: Partial<AuditSearch>) => onSearch({ ...search, ...change });
  const index = entries?.findIndex((e) => e.id === search.entry) ?? -1;
  const open = index >= 0 ? entries![index] : undefined;
  const show = (entry: AuditEntry | undefined) => entry && set({ entry: entry.id });

  const actors = [
    { value: "system", label: "ferricheck itself" },
    ...(members.data ?? []).map((m) => ({ value: m.userId, label: m.name })),
    ...(apiKeys.data ?? []).map((k) => ({ value: k.id, label: `${k.name} (API key)` })),
  ];

  const columns: Column<AuditEntry>[] = [
    {
      id: "when",
      header: "Time",
      width: "w-36",
      cell: (e) => (
        <time
          dateTime={e.createdAt}
          title={exact(e.createdAt)}
          className="text-muted-foreground tabular-nums"
          suppressHydrationWarning
        >
          {stamp(e.createdAt)}
        </time>
      ),
    },
    { id: "who", header: "Actor", width: "w-44", cell: (e) => <Actor entry={e} /> },
    {
      id: "action",
      header: "Action",
      width: "w-56",
      cell: (e) => (
        <button type="button" className={`block max-w-full truncate ${rowLink}`} onClick={() => show(e)}>
          {actionLabel(e.action)}
        </button>
      ),
    },
    {
      id: "target",
      header: "Resource",
      grow: true,
      hideBelow: "md",
      cell: (e) => <Target org={org} target={resolve(e)} />,
    },
    ...(project
      ? []
      : [
          {
            id: "project",
            header: "Project",
            width: "w-40 max-w-40",
            hideBelow: "lg",
            cell: (e: AuditEntry) =>
              e.projectSlug && (
                <Truncate className="text-muted-foreground">{projectName.get(e.projectSlug) ?? e.projectSlug}</Truncate>
              ),
          } satisfies Column<AuditEntry>,
        ]),
  ];

  return (
    <>
      <PageHeader title="Audit log" description={description} />
      <FilterBar
        active={active}
        onClear={() => onSearch({})}
        end={
          <Button variant="outline" asChild>
            <a href={exportUrl(org, project, filter, facet)} download>
              <Download /> Export
            </a>
          </Button>
        }
      >
        <FacetFilter
          title="Actor"
          multiple={false}
          options={actors}
          value={search.actor ? [search.actor] : []}
          onChange={([actor]) => set({ actor })}
        />
        <FacetFilter
          title="Action"
          multiple={false}
          options={ACTION_GROUPS}
          value={search.action ? [search.action] : []}
          onChange={([action]) => set({ action })}
        />
        {!project && (projects.data?.length ?? 0) > 1 && (
          <FacetFilter
            title="Project"
            options={(projects.data ?? []).map((p) => ({ value: p.slug, label: p.name }))}
            value={facet}
            onChange={(value) => set({ project: value.length > 0 ? value : undefined })}
          />
        )}
        <DateRangeFilter value={{ from: search.from, to: search.to }} onChange={(range) => set(range)} />
        {search.target && (
          <Button variant="outline" className="shrink-0 gap-1.5 px-3" onClick={() => set({ target: undefined })}>
            Resource
            <span className="max-w-40 truncate font-normal">
              {(entries?.[0] && resolve(entries[0]).label) ?? search.target}
            </span>
            <X aria-label="Remove filter" />
          </Button>
        )}
      </FilterBar>
      <DataTable
        label="Audit log"
        density="compact"
        rows={entries}
        loading={audit.isPending}
        error={audit.error && { message: audit.error.message }}
        onRetry={() => void audit.refetch()}
        rowKey={(e) => e.id}
        activeKey={open?.id}
        columns={columns}
        skeletonRows={12}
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
          active > 0 ? (
            <EmptyState
              icon={ScrollText}
              title="No entries match these filters"
              description="Widen the dates or clear a filter."
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({})}>
                  Clear filters
                </Button>
              }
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
      {open && (
        <EntrySheet
          org={org}
          entry={open}
          target={resolve(open)}
          onClose={() => set({ entry: undefined })}
          onPrevious={index > 0 ? () => show(entries![index - 1]) : undefined}
          onNext={index < entries!.length - 1 ? () => show(entries![index + 1]) : undefined}
          onOnlyThis={() => set({ target: open.target, entry: undefined })}
        />
      )}
      {!project && (
        <div className="mt-10">
          <AuditStream org={org} />
        </div>
      )}
    </>
  );
}

function EntrySheet({
  org,
  entry,
  target,
  onClose,
  onPrevious,
  onNext,
  onOnlyThis,
}: {
  org: string;
  entry: AuditEntry;
  target: ResolvedTarget;
  onClose: () => void;
  onPrevious?: () => void;
  onNext?: () => void;
  onOnlyThis: () => void;
}) {
  const changed = changes(entry);
  return (
    <DetailSheet
      open
      onOpenChange={(next) => !next && onClose()}
      title={actionLabel(entry.action)}
      description={<time dateTime={entry.createdAt}>{exact(entry.createdAt)}</time>}
      onPrevious={onPrevious}
      onNext={onNext}
      footer={
        entry.target && (
          <Button variant="outline" size="sm" onClick={onOnlyThis}>
            Show only this resource
          </Button>
        )
      }
    >
      <div className="flex flex-col gap-6">
        <SheetFields>
          <SheetField label="Actor">
            <div className="flex flex-col">
              <span>{actorName(entry)}</span>
              {entry.actorEmail && entry.actorKind !== "api_key" && (
                <span className="text-muted-foreground">{entry.actorEmail}</span>
              )}
            </div>
          </SheetField>
          <SheetField label="Signed in with">
            {METHODS[entry.authMethod] ?? entry.authMethod}
            {entry.mcpClient && <span className="text-muted-foreground"> through {entry.mcpClient}</span>}
          </SheetField>
          {entry.agentRunId && entry.projectSlug && (
            <SheetField label="Agent run">
              <Link
                to="/$org/$project/agent-runs/$runId"
                params={{ org, project: entry.projectSlug, runId: entry.agentRunId }}
                className="text-link hover:underline"
              >
                View the run
              </Link>
            </SheetField>
          )}
          <SheetField label="Action">
            <code className="font-mono type-meta">{entry.action}</code>
          </SheetField>
          {entry.target && (
            <SheetField label="Resource">
              <div className="flex flex-col">
                {target.route && target.label ? (
                  <Link
                    to={target.route.to}
                    params={{ org, ...target.route.params }}
                    search={target.route.search}
                    className="text-link hover:underline"
                  >
                    {target.label}
                  </Link>
                ) : (
                  target.label && <span>{target.label}</span>
                )}
                {entry.target !== target.label && (
                  <code className="font-mono type-meta break-all text-muted-foreground">{entry.target}</code>
                )}
              </div>
            </SheetField>
          )}
          {entry.ip && (
            <SheetField label="IP address">
              <code className="font-mono type-meta">{entry.ip}</code>
            </SheetField>
          )}
          {entry.userAgent && (
            <SheetField label="User agent">
              <span className="type-meta text-muted-foreground">{entry.userAgent}</span>
            </SheetField>
          )}
        </SheetFields>
        {changed.length > 0 && (
          <section aria-labelledby="entry-changes" className="flex flex-col gap-2">
            <h3 id="entry-changes" className="type-subheading">
              Changes
            </h3>
            <ul className="flex flex-col divide-y rounded-md border">
              {changed.map((change) => (
                <li key={change.path} className="flex flex-col gap-1 px-3 py-2">
                  <code className="font-mono type-meta text-muted-foreground">{change.path}</code>
                  <span className="break-words">
                    <span className="text-muted-foreground line-through">{change.before}</span>
                    <span className="mx-1.5 text-faint">→</span>
                    {change.after}
                  </span>
                </li>
              ))}
            </ul>
          </section>
        )}
        <section aria-labelledby="entry-payload" className="flex flex-col gap-2">
          <h3 id="entry-payload" className="type-subheading">
            Payload
          </h3>
          <CodeBlock code={JSON.stringify(entry.data ?? {}, null, 2)} language="json" label="Copy payload" />
        </section>
      </div>
    </DetailSheet>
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
                  <Link to="/$org/alerts/channels" params={{ org }} className="text-link hover:underline">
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
