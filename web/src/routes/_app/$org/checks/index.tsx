import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { BellOff, Plus, Search, Sparkles } from "lucide-react";
import { z } from "zod";
import { checksQuery, locationsQuery, projectsQuery } from "#/api/queries";
import type { Check } from "#/api/queries";
import { CheckMenu } from "#/components/app/check-actions";
import { Page, PageHeader } from "#/components/app/page";
import { KindIcon, StatusDot, kindLabel } from "#/components/app/status";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle } from "#/components/ui/empty";
import { InputGroup, InputGroupAddon, InputGroupInput } from "#/components/ui/input-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { ago, interval, ms, percent } from "#/lib/format";

const search = z.object({
  q: z.string().optional(),
  status: z.enum(["all", "failing", "degraded", "passing", "paused", "pending"]).default("all"),
  kind: z.enum(["all", "http", "tcp", "browser", "performance", "heartbeat"]).default("all"),
  project: z.string().optional(),
  tag: z.string().optional(),
});

export const Route = createFileRoute("/_app/$org/checks/")({
  validateSearch: search,
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(checksQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Checks · ferricheck" }] }),
  component: Checks,
});

const ORDER: Record<string, number> = {
  failing: 0,
  degraded: 1,
  pending: 2,
  passing: 3,
  paused: 4,
};

function lastRun(check: Check) {
  return check.states.reduce<Check["states"][number] | undefined>(
    (latest, state) => (!latest || state.lastRunAt > latest.lastRunAt ? state : latest),
    undefined,
  );
}

function Checks() {
  const { org } = Route.useParams();
  const filters = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const locationName = useMemo(() => new Map(locations.map((l) => [l.id, l.name])), [locations]);

  const visible = useMemo(() => {
    const q = filters.q?.toLowerCase();
    return checks
      .filter((check) => filters.status === "all" || check.status === filters.status)
      .filter((check) => filters.kind === "all" || check.kind === filters.kind)
      .filter((check) => !filters.project || check.projectId === filters.project)
      .filter((check) => !filters.tag || check.tags.includes(filters.tag))
      .filter((check) => !q || check.name.toLowerCase().includes(q) || check.tags.some((tag) => tag.includes(q)))
      .sort((a, b) => (ORDER[a.status] ?? 9) - (ORDER[b.status] ?? 9) || a.name.localeCompare(b.name));
  }, [checks, filters]);

  const counts = useMemo(() => {
    const result: Record<string, number> = { all: checks.length };
    for (const check of checks) result[check.status] = (result[check.status] ?? 0) + 1;
    return result;
  }, [checks]);

  const set = (patch: Partial<z.infer<typeof search>>) =>
    navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true });

  return (
    <Page>
      <PageHeader
        title="Checks"
        description="Everything ferricheck runs for you, worst first."
        actions={
          <>
            <Button variant="outline" asChild>
              <Link to="/$org/drafts" params={{ org }}>
                <Sparkles /> Write with AI
              </Link>
            </Button>
            <Button asChild>
              <Link to="/$org/checks/new" params={{ org }}>
                <Plus /> New check
              </Link>
            </Button>
          </>
        }
      >
        <div className="flex flex-wrap items-center gap-2">
          <InputGroup className="w-64">
            <InputGroupAddon>
              <Search />
            </InputGroupAddon>
            <InputGroupInput
              placeholder="Filter by name or tag"
              defaultValue={filters.q}
              onChange={(event) => set({ q: event.target.value || undefined })}
            />
          </InputGroup>
          <ToggleGroup
            type="single"
            variant="outline"
            size="sm"
            value={filters.status}
            onValueChange={(value) => value && set({ status: value as z.infer<typeof search>["status"] })}
          >
            {(["all", "failing", "degraded", "passing", "paused"] as const).map((status) => (
              <ToggleGroupItem key={status} value={status} className="gap-1.5 px-3 capitalize">
                {status !== "all" && <StatusDot status={status} className="size-2" />}
                {status}
                <span className="text-muted-foreground tabular-nums">{counts[status] ?? 0}</span>
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
          <Select value={filters.kind} onValueChange={(kind) => set({ kind: kind as z.infer<typeof search>["kind"] })}>
            <SelectTrigger size="sm" className="w-36">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="all">All kinds</SelectItem>
              {(["http", "tcp", "browser", "performance", "heartbeat"] as const).map((kind) => (
                <SelectItem key={kind} value={kind}>
                  {kindLabel(kind)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          {projects.length > 1 && (
            <Select
              value={filters.project ?? "all"}
              onValueChange={(project) => set({ project: project === "all" ? undefined : project })}
            >
              <SelectTrigger size="sm" className="w-40">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">All projects</SelectItem>
                {projects.map((project) => (
                  <SelectItem key={project.id} value={project.id}>
                    {project.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}
          {filters.tag && (
            <Badge variant="secondary" className="cursor-pointer" onClick={() => set({ tag: undefined })}>
              tag: {filters.tag} ×
            </Badge>
          )}
        </div>
      </PageHeader>

      {visible.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyTitle>{checks.length === 0 ? "No checks yet" : "No checks match"}</EmptyTitle>
            <EmptyDescription>
              {checks.length === 0 ? "Create one to start monitoring." : "Clear a filter to see more."}
            </EmptyDescription>
          </EmptyHeader>
          {checks.length === 0 && (
            <EmptyContent>
              <Button asChild>
                <Link to="/$org/checks/new" params={{ org }}>
                  <Plus /> New check
                </Link>
              </Button>
            </EmptyContent>
          )}
        </Empty>
      ) : (
        <div className="rounded-lg border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead className="w-8" />
                <TableHead>Name</TableHead>
                <TableHead className="hidden md:table-cell">Kind</TableHead>
                <TableHead className="hidden lg:table-cell">Locations</TableHead>
                <TableHead className="hidden md:table-cell">Schedule</TableHead>
                <TableHead className="text-right">Uptime 24h</TableHead>
                <TableHead className="hidden text-right sm:table-cell">Last run</TableHead>
                <TableHead className="w-10" />
              </TableRow>
            </TableHeader>
            <TableBody>
              {visible.map((check) => {
                const last = lastRun(check);
                const muted = check.mutedUntil && new Date(check.mutedUntil) > new Date();
                return (
                  <TableRow
                    key={check.id}
                    className="cursor-pointer"
                    onClick={() => navigate({ to: "/$org/checks/$checkId", params: { org, checkId: check.id } })}
                  >
                    <TableCell>
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <span className="inline-flex">
                            <StatusDot status={check.status} />
                          </span>
                        </TooltipTrigger>
                        <TooltipContent className="capitalize">{check.status}</TooltipContent>
                      </Tooltip>
                    </TableCell>
                    <TableCell>
                      <div className="flex items-center gap-2">
                        <Link
                          to="/$org/checks/$checkId"
                          params={{ org, checkId: check.id }}
                          className="font-medium hover:underline"
                          onClick={(event) => event.stopPropagation()}
                        >
                          {check.name}
                        </Link>
                        {muted && <BellOff className="size-3.5 text-muted-foreground" aria-label="Muted" />}
                      </div>
                      {check.tags.length > 0 && (
                        <div className="mt-1 flex flex-wrap gap-1">
                          {check.tags.map((tag) => (
                            <Badge
                              key={tag}
                              variant="secondary"
                              className="px-1.5 text-[11px]"
                              onClick={(event) => {
                                event.stopPropagation();
                                set({ tag });
                              }}
                            >
                              {tag}
                            </Badge>
                          ))}
                        </div>
                      )}
                    </TableCell>
                    <TableCell className="hidden md:table-cell">
                      <span className="flex items-center gap-2 text-muted-foreground">
                        <KindIcon kind={check.kind} />
                        {kindLabel(check.kind)}
                      </span>
                    </TableCell>
                    <TableCell className="hidden text-muted-foreground lg:table-cell">
                      {check.kind === "heartbeat"
                        ? "Pinged"
                        : check.locations.map((id) => locationName.get(id) ?? "?").join(", ")}
                    </TableCell>
                    <TableCell className="hidden text-muted-foreground md:table-cell">
                      {check.kind === "heartbeat"
                        ? interval(check.config.periodSeconds)
                        : interval(check.intervalSeconds)}
                    </TableCell>
                    <TableCell className="text-right tabular-nums">{percent(check.uptime24h)}</TableCell>
                    <TableCell className="hidden text-right text-muted-foreground sm:table-cell">
                      {last ? (
                        <span className="tabular-nums">
                          {ago(last.lastRunAt)} · {ms(last.lastDurationMs)}
                        </span>
                      ) : (
                        "never"
                      )}
                    </TableCell>
                    <TableCell>
                      <CheckMenu org={org} check={check} />
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </div>
      )}
    </Page>
  );
}
