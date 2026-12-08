import { useQueries, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { Flame, Pencil, Plus, Target, Trash2, X } from "lucide-react";
import { Fragment, useEffect, useState } from "react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksByIdQuery, keys, sloStatusQuery, slosQuery } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel } from "#/components/app/page";
import { DOT, StatusBadge, TEXT, statusLabel } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { ScrollArea } from "#/components/ui/scroll-area";
import { Skeleton } from "#/components/ui/skeleton";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { useAction } from "#/hooks/use-action";
import { useCheckChoices } from "#/hooks/use-check-choices";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { count } from "#/lib/format";
import {
  budgetBarPercent,
  budgetTone,
  formatBudgetRemaining,
  formatBurnRate,
  formatExhaustionEta,
  formatSloPercent,
  formatWindowMinutes,
} from "#/lib/slo";

type Slo = Schemas["Slo"];
type SloSliKind = Schemas["SloSliKind"];
type BurnRateVerdict = Schemas["BurnRateVerdict"];
type BurnRateRule = Schemas["BurnRateRule"];

const SEVERITY_TONE: Record<Schemas["Severity"], Tone> = {
  critical: "bad",
  major: "bad",
  minor: "warn",
};

const SLI_OPTIONS: { value: SloSliKind; label: string }[] = [
  { value: "availability", label: "Availability" },
  { value: "latency_budget", label: "Latency budget" },
];

const MAX_INLINE_CHECKS = 5;
const MAX_COVERING_PILLS = 4;

function parseStrictInt(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const parsed = Number(trimmed);
  return Number.isInteger(parsed) ? parsed : null;
}

function parseStrictNumber(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) ? parsed : null;
}

function validateSloFields(input: {
  name: string;
  sliKind: SloSliKind;
  targetPct: string;
  windowDays: string;
  minRunsForAlert: string;
  latencyThresholdMs: string;
}) {
  const trimmedName = input.name.trim();
  if (!trimmedName) {
    throw new Error("Enter a name for this SLO.");
  }
  const parsedTarget = parseStrictNumber(input.targetPct);
  if (parsedTarget === null || parsedTarget <= 0 || parsedTarget >= 100) {
    throw new Error("Target attainment must be strictly between 0 and 100 (for example, 99.9).");
  }
  const parsedWindow = parseStrictInt(input.windowDays);
  if (parsedWindow === null || parsedWindow < 1 || parsedWindow > 90) {
    throw new Error("Rolling window must be a whole number between 1 and 90 days.");
  }
  const parsedMinRuns = parseStrictInt(input.minRunsForAlert);
  if (parsedMinRuns === null || parsedMinRuns < 1) {
    throw new Error("Minimum runs for alert must be a whole number of at least 1.");
  }
  let parsedThreshold: number | null = null;
  if (input.sliKind === "latency_budget") {
    parsedThreshold = parseStrictInt(input.latencyThresholdMs);
    if (parsedThreshold === null || parsedThreshold < 1) {
      throw new Error("Latency threshold must be a whole number of milliseconds of at least 1.");
    }
  }
  return { trimmedName, parsedTarget, parsedWindow, parsedMinRuns, parsedThreshold };
}

function BurnRateBadge({ verdict, minRuns }: { verdict: BurnRateVerdict; minRuns: number }) {
  const tone: Tone = verdict.firing ? SEVERITY_TONE[verdict.severity] : "ok";
  const windows = `${formatWindowMinutes(verdict.longWindowMinutes)}/${formatWindowMinutes(verdict.shortWindowMinutes)}`;
  const badgeStyle = verdict.firing
    ? tone === "bad"
      ? "border-bad/40 bg-bad-subtle text-bad-foreground"
      : "border-warn/40 bg-warn-subtle text-warn-foreground"
    : "border-border bg-sunken text-muted-foreground";

  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span
          tabIndex={0}
          className={cn(
            "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 type-meta font-medium tabular-nums focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
            badgeStyle,
          )}
        >
          {verdict.firing ? (
            <Flame className="size-3 shrink-0" aria-hidden />
          ) : (
            <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", DOT.ok)} />
          )}
          <span>{formatBurnRate(verdict.burnRateThreshold)}</span>
          <span>{statusLabel(verdict.severity)}</span>
          <span className="opacity-75">({windows})</span>
          <span className="font-semibold">{verdict.firing ? "Firing" : "OK"}</span>
        </span>
      </TooltipTrigger>
      <TooltipContent className="max-w-xs space-y-1">
        <p className="font-medium">{verdict.ruleName}</p>
        <p className="tabular-nums">
          Long ({formatWindowMinutes(verdict.longWindowMinutes)}): {formatBurnRate(verdict.longBurnRate)} (
          {count(verdict.longCounts.bad)}/{count(verdict.longCounts.total)} bad)
        </p>
        <p className="tabular-nums">
          Short ({formatWindowMinutes(verdict.shortWindowMinutes)}): {formatBurnRate(verdict.shortBurnRate)} (
          {count(verdict.shortCounts.bad)}/{count(verdict.shortCounts.total)} bad)
        </p>
        {!verdict.sufficientSamples && (
          <p className="text-muted-foreground">Waiting for at least {count(minRuns)} judged runs before alerting.</p>
        )}
      </TooltipContent>
    </Tooltip>
  );
}

function RuleSkeletonBadge({ rule }: { rule: BurnRateRule }) {
  const windows = `${formatWindowMinutes(rule.longWindowMinutes)}/${formatWindowMinutes(rule.shortWindowMinutes)}`;
  return (
    <span className="inline-flex items-center gap-1.5 rounded-full border border-border bg-sunken px-2.5 py-0.5 type-meta text-muted-foreground tabular-nums">
      <span>{formatBurnRate(rule.burnRate)}</span>
      <span>{statusLabel(rule.severity)}</span>
      <span className="opacity-75">({windows})</span>
    </span>
  );
}

function SloCard({
  org,
  project,
  slo,
  checkNames,
  checksPending,
  canEdit,
  onEdit,
  onDelete,
}: {
  org: string;
  project: string;
  slo: Slo;
  checkNames: Map<string, string>;
  checksPending: boolean;
  canEdit: boolean;
  onEdit: (slo: Slo) => void;
  onDelete: (slo: Slo) => Promise<unknown>;
}) {
  const status = useQuery(sloStatusQuery(org, project, slo.id));
  const evaluation = status.data?.evaluation;
  const activeSeverity = evaluation?.activeSeverity ?? null;
  const remaining = evaluation?.budgetRemainingPct;
  const barTone = remaining != null ? budgetTone(remaining) : "neutral";
  const barWidth = remaining != null ? budgetBarPercent(remaining) : 0;
  const eta = formatExhaustionEta(evaluation?.exhaustionEtaMinutes);
  const totalRuns = evaluation?.windowCounts.total ?? 0;
  const badRuns = evaluation?.windowCounts.bad ?? 0;
  const goodRuns = Math.max(0, totalRuns - badRuns);

  return (
    <Panel className="overflow-hidden">
      <div className="flex flex-col gap-4 p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 flex-1 space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="type-card-title">{slo.name}</h2>
              {!slo.enabled ? (
                <StatusBadge status="paused" label="Disabled" />
              ) : activeSeverity ? (
                <StatusBadge
                  status={activeSeverity}
                  label={`${statusLabel(activeSeverity)} burn`}
                  tone={SEVERITY_TONE[activeSeverity]}
                />
              ) : status.isSuccess ? (
                <StatusBadge status="healthy" />
              ) : null}
              <Badge variant="outline" className="font-normal text-muted-foreground">
                {slo.sliKind === "latency_budget" && slo.latencyThresholdMs != null
                  ? `Latency ≤ ${count(slo.latencyThresholdMs)} ms`
                  : "Availability"}
              </Badge>
              <Badge variant="outline" className="font-normal text-muted-foreground tabular-nums">
                {slo.windowDays}d window
              </Badge>
            </div>
            {slo.description && <p className="max-w-[72ch] type-prose text-muted-foreground">{slo.description}</p>}
            <div className="type-meta text-muted-foreground">
              Scope:{" "}
              {slo.checkIds.length === 0 ? (
                <span className="text-foreground">All project checks</span>
              ) : (
                <span className="inline-flex flex-wrap items-center gap-x-1">
                  {slo.checkIds.slice(0, MAX_INLINE_CHECKS).map((checkId, index) => {
                    const checkName = checkNames.get(checkId);
                    return (
                      <Fragment key={checkId}>
                        {index > 0 && <span className="text-faint">,</span>}
                        {checkName ? (
                          <Link
                            to="/$org/$project/checks/$checkId"
                            params={{ org, project, checkId }}
                            className="font-medium text-link underline-offset-4 hover:underline"
                          >
                            {checkName}
                          </Link>
                        ) : (
                          <span className="text-muted-foreground">
                            {checksPending ? "Loading check…" : "Deleted check"}
                          </span>
                        )}
                      </Fragment>
                    );
                  })}
                  {slo.checkIds.length > MAX_INLINE_CHECKS && (
                    <>
                      <span className="text-faint">,</span>
                      <Popover>
                        <PopoverTrigger asChild>
                          <button
                            type="button"
                            className="rounded-xs font-medium text-link underline-offset-4 hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                          >
                            +{count(slo.checkIds.length - MAX_INLINE_CHECKS)} more
                          </button>
                        </PopoverTrigger>
                        <PopoverContent align="start" className="w-72 p-3">
                          <div className="mb-2 type-label text-muted-foreground">
                            Covered checks ({count(slo.checkIds.length)})
                          </div>
                          <ScrollArea className="max-h-56">
                            <ul className="flex flex-col gap-1.5 pr-2 type-meta">
                              {slo.checkIds.map((checkId) => {
                                const checkName = checkNames.get(checkId);
                                return (
                                  <li key={checkId} className="truncate">
                                    {checkName ? (
                                      <Link
                                        to="/$org/$project/checks/$checkId"
                                        params={{ org, project, checkId }}
                                        className="font-medium text-link underline-offset-4 hover:underline"
                                      >
                                        {checkName}
                                      </Link>
                                    ) : (
                                      <span className="text-muted-foreground">
                                        {checksPending ? "Loading check…" : `Deleted check (${checkId.slice(0, 8)}…)`}
                                      </span>
                                    )}
                                  </li>
                                );
                              })}
                            </ul>
                          </ScrollArea>
                        </PopoverContent>
                      </Popover>
                    </>
                  )}
                </span>
              )}
              {" · "}
              Min runs to alert: <span className="tabular-nums">{count(slo.minRunsForAlert)}</span>
              {status.data?.evaluatedAt && (
                <>
                  {" · "}
                  Evaluated <Timestamp iso={status.data.evaluatedAt} />
                </>
              )}
            </div>
          </div>
          {canEdit && (
            <div className="flex shrink-0 items-center gap-1">
              <Button variant="ghost" size="sm" onClick={() => onEdit(slo)}>
                <Pencil />
                Edit
              </Button>
              <ConfirmDialog
                title={`Delete “${slo.name}”?`}
                description="Its SLO target, burn-rate rules, and persisted alert state are removed permanently. Your checks and run history stay intact."
                action="Delete SLO"
                onConfirm={() => onDelete(slo)}
              >
                <Button variant="ghost" size="sm" className="text-muted-foreground hover:text-destructive-foreground">
                  <Trash2 />
                  Delete
                </Button>
              </ConfirmDialog>
            </div>
          )}
        </div>

        {status.error ? (
          <InlineAlert tone="bad" title="Could not load SLO status">
            {status.error instanceof Error ? status.error.message : "Failed to evaluate this SLO."}
          </InlineAlert>
        ) : status.isPending ? (
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
            <Skeleton className="h-14 w-full" />
            <Skeleton className="h-14 w-full" />
            <Skeleton className="h-14 w-full" />
            <Skeleton className="h-14 w-full" />
          </div>
        ) : evaluation ? (
          <div className="grid gap-4 rounded-md border bg-sunken/50 p-4 sm:grid-cols-2 lg:grid-cols-4">
            <div className="flex flex-col gap-0.5">
              <span className="type-label text-muted-foreground">Target</span>
              <span className="type-metric tabular-nums">{formatSloPercent(slo.targetPct)}</span>
              <span className="type-meta text-faint tabular-nums">
                {formatSloPercent(evaluation.errorBudgetFraction * 100)} error budget
              </span>
            </div>

            <div className="flex flex-col gap-0.5">
              <span className="type-label text-muted-foreground">Attainment</span>
              <span
                className={cn(
                  "type-metric tabular-nums",
                  evaluation.attainmentPct < slo.targetPct ? TEXT.bad : TEXT.ok,
                )}
              >
                {formatSloPercent(evaluation.attainmentPct)}
              </span>
              <span className="type-meta text-faint tabular-nums">
                {totalRuns > 0 ? `${count(goodRuns)} / ${count(totalRuns)} good runs` : "No runs in window"}
              </span>
            </div>

            <div className="flex flex-col gap-1.5">
              <div className="flex items-baseline justify-between gap-2">
                <span className="type-label text-muted-foreground">Budget remaining</span>
                <span className={cn("type-meta font-semibold tabular-nums", TEXT[barTone])}>
                  {formatBudgetRemaining(evaluation.budgetRemainingPct)}
                </span>
              </div>
              <div
                role="progressbar"
                aria-label={`Error budget remaining for ${slo.name}`}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={Math.round(barWidth)}
                className="h-2 w-full overflow-hidden rounded-full bg-border"
              >
                <div
                  className={cn("h-full rounded-full transition-all", DOT[barTone])}
                  style={{ width: `${barWidth}%` }}
                />
              </div>
              <span className="type-meta text-faint tabular-nums">
                {evaluation.budgetRemainingPct < 0
                  ? `${formatBudgetRemaining(evaluation.budgetConsumedPct)} consumed (overspent)`
                  : `${formatBudgetRemaining(evaluation.budgetConsumedPct)} consumed`}
              </span>
            </div>

            <div className="flex flex-col gap-0.5">
              <span className="type-label text-muted-foreground">Exhaustion ETA</span>
              <span className={cn("type-metric tabular-nums", eta.tone !== "neutral" && TEXT[eta.tone])}>
                {eta.label}
              </span>
              <span className="type-meta text-faint">At current burn rate</span>
            </div>
          </div>
        ) : null}

        <div className="flex flex-wrap items-center gap-2">
          <span className="type-label text-faint">Burn-rate rules</span>
          {evaluation
            ? evaluation.verdicts.map((verdict) => (
                <BurnRateBadge key={verdict.ruleName} verdict={verdict} minRuns={slo.minRunsForAlert} />
              ))
            : slo.burnRateRules.map((rule) => <RuleSkeletonBadge key={rule.name} rule={rule} />)}
        </div>
      </div>
    </Panel>
  );
}

function CreateSloDialog({
  org,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [checkIds, setCheckIds] = useState<string[]>([]);
  const [search, setSearch] = useState("");
  const [sliKind, setSliKind] = useState<SloSliKind>("availability");
  const [latencyThresholdMs, setLatencyThresholdMs] = useState("500");
  const [targetPct, setTargetPct] = useState("99.9");
  const [windowDays, setWindowDays] = useState("30");
  const [minRunsForAlert, setMinRunsForAlert] = useState("10");

  const choices = useCheckChoices({
    org,
    project,
    search,
    picked: checkIds,
    enabled: open,
  });

  const create = useAction(
    (body: Schemas["CreateSloInput"]) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/slos", {
          params: { path: { org, project } },
          body,
        }),
      ),
    {
      success: "SLO created",
      invalidates: [[...keys.org(org), "projects", project, "slos"]],
      inline: true,
    },
  );

  const resetForm = () => {
    setName("");
    setDescription("");
    setCheckIds([]);
    setSearch("");
    setSliKind("availability");
    setLatencyThresholdMs("500");
    setTargetPct("99.9");
    setWindowDays("30");
    setMinRunsForAlert("10");
  };

  const handleOpenChange = (next: boolean) => {
    if (!next) resetForm();
    onOpenChange(next);
  };

  const submit = async () => {
    const { trimmedName, parsedTarget, parsedWindow, parsedMinRuns, parsedThreshold } = validateSloFields({
      name,
      sliKind,
      targetPct,
      windowDays,
      minRunsForAlert,
      latencyThresholdMs,
    });

    await create.mutateAsync({
      name: trimmedName,
      description: description.trim(),
      checkIds,
      sliKind,
      latencyThresholdMs: parsedThreshold,
      targetPct: parsedTarget,
      windowDays: parsedWindow,
      minRunsForAlert: parsedMinRuns,
      enabled: true,
    });
  };

  return (
    <FormDialog
      open={open}
      onOpenChange={handleOpenChange}
      title="Create SLO"
      description="Track an availability or latency objective with Google SRE multi-window burn-rate alerts."
      size="lg"
      submitLabel="Create SLO"
      errorTitle="SLO not created"
      onSubmit={submit}
    >
      <Field>
        <FieldLabel htmlFor="slo-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="slo-name"
              placeholder="Checkout availability"
              value={name}
              aria-invalid={Boolean(error)}
              onChange={(event) => setName(event.target.value)}
            />
          )}
        </DialogField>
      </Field>

      <Field>
        <FieldLabel htmlFor="slo-description">Description</FieldLabel>
        <DialogField name="description">
          {(error) => (
            <Textarea
              id="slo-description"
              rows={2}
              placeholder="Optional context on what user journey this objective protects."
              value={description}
              aria-invalid={Boolean(error)}
              onChange={(event) => setDescription(event.target.value)}
            />
          )}
        </DialogField>
      </Field>

      <FieldSet>
        <FieldLegend variant="label">Checks</FieldLegend>
        <DialogField
          name="checkIds"
          description={
            checkIds.length === 0
              ? "Leave empty to include every check in this project."
              : checkIds.length === 1
                ? "Covers 1 selected check."
                : `Covers ${checkIds.length} selected checks.`
          }
        >
          {(error) => (
            <div className="flex flex-col gap-2">
              <SearchField value={search} onChange={setSearch} placeholder="Find a check" label="Find a check" />
              <ScrollArea
                className={cn("h-44 rounded-md border", error && "border-destructive")}
                aria-invalid={Boolean(error)}
              >
                <div className="flex flex-col p-1">
                  {choices.loading && <p className="px-2 py-1.5 text-muted-foreground">Loading checks…</p>}
                  {!choices.loading && choices.checks.length === 0 && (
                    <p className="px-2 py-1.5 text-muted-foreground">
                      {search ? `No checks match “${search}”.` : "No checks in this project yet."}
                    </p>
                  )}
                  {choices.more && (
                    <p className="px-2 py-1.5 type-meta text-faint">More checks match; type to narrow them down.</p>
                  )}
                  {choices.checks.map((check) => {
                    const checked = checkIds.includes(check.id);
                    return (
                      <label
                        key={check.id}
                        className="flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 hover:bg-accent"
                      >
                        <Checkbox
                          checked={checked}
                          onCheckedChange={(on) =>
                            setCheckIds(on ? [...checkIds, check.id] : checkIds.filter((id) => id !== check.id))
                          }
                        />
                        <span className="min-w-0 flex-1 truncate">{check.name}</span>
                        {check.tags.length > 0 && (
                          <span className="truncate type-meta text-faint">{check.tags.join(", ")}</span>
                        )}
                      </label>
                    );
                  })}
                </div>
              </ScrollArea>
            </div>
          )}
        </DialogField>
      </FieldSet>

      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel>SLI kind</FieldLabel>
          <SegmentedControl
            label="SLI kind"
            items={SLI_OPTIONS}
            value={sliKind}
            onChange={(next) => setSliKind(next)}
          />
          <FieldDescription>
            {sliKind === "availability"
              ? "Passing runs count as good; failed or timed-out runs burn budget."
              : "Passing runs finishing within the latency threshold count as good."}
          </FieldDescription>
        </Field>

        {sliKind === "latency_budget" && (
          <Field>
            <FieldLabel htmlFor="slo-latency-ms">Latency threshold (ms)</FieldLabel>
            <DialogField name="latencyThresholdMs">
              {(error) => (
                <Input
                  id="slo-latency-ms"
                  type="number"
                  min={1}
                  step={1}
                  value={latencyThresholdMs}
                  aria-invalid={Boolean(error)}
                  onChange={(event) => setLatencyThresholdMs(event.target.value)}
                />
              )}
            </DialogField>
            <FieldDescription>Runs slower than this count against the error budget.</FieldDescription>
          </Field>
        )}
      </div>

      <div className="grid gap-4 sm:grid-cols-3">
        <Field>
          <FieldLabel htmlFor="slo-target">Target (%)</FieldLabel>
          <DialogField name="targetPct">
            {(error) => (
              <Input
                id="slo-target"
                type="number"
                min={0.01}
                max={99.999}
                step="any"
                value={targetPct}
                aria-invalid={Boolean(error)}
                onChange={(event) => setTargetPct(event.target.value)}
              />
            )}
          </DialogField>
          <FieldDescription>Strictly between 0 and 100.</FieldDescription>
        </Field>

        <Field>
          <FieldLabel htmlFor="slo-window-days">Window (days)</FieldLabel>
          <DialogField name="windowDays">
            {(error) => (
              <Input
                id="slo-window-days"
                type="number"
                min={1}
                max={90}
                step={1}
                value={windowDays}
                aria-invalid={Boolean(error)}
                onChange={(event) => setWindowDays(event.target.value)}
              />
            )}
          </DialogField>
          <FieldDescription>Rolling window (1–90 days).</FieldDescription>
        </Field>

        <Field>
          <FieldLabel htmlFor="slo-min-runs">Min runs for alert</FieldLabel>
          <DialogField name="minRunsForAlert">
            {(error) => (
              <Input
                id="slo-min-runs"
                type="number"
                min={1}
                step={1}
                value={minRunsForAlert}
                aria-invalid={Boolean(error)}
                onChange={(event) => setMinRunsForAlert(event.target.value)}
              />
            )}
          </DialogField>
          <FieldDescription>Minimum judged runs before firing.</FieldDescription>
        </Field>
      </div>
    </FormDialog>
  );
}

function EditSloDialog({
  org,
  project,
  slo,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  slo: Slo | null;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [snapshot, setSnapshot] = useState<Slo | null>(slo);
  const current = slo ?? snapshot;

  const [name, setName] = useState(current?.name ?? "");
  const [description, setDescription] = useState(current?.description ?? "");
  const [checkIds, setCheckIds] = useState<string[]>(current?.checkIds ?? []);
  const [search, setSearch] = useState("");
  const [sliKind, setSliKind] = useState<SloSliKind>(current?.sliKind ?? "availability");
  const [latencyThresholdMs, setLatencyThresholdMs] = useState(
    current?.latencyThresholdMs != null ? String(current.latencyThresholdMs) : "500",
  );
  const [targetPct, setTargetPct] = useState(current ? String(current.targetPct) : "99.9");
  const [windowDays, setWindowDays] = useState(current ? String(current.windowDays) : "30");
  const [minRunsForAlert, setMinRunsForAlert] = useState(current ? String(current.minRunsForAlert) : "10");
  const [enabled, setEnabled] = useState(current?.enabled ?? true);

  useEffect(() => {
    if (!open || !slo) return;
    setSnapshot(slo);
    setName(slo.name);
    setDescription(slo.description);
    setCheckIds(slo.checkIds);
    setSearch("");
    setSliKind(slo.sliKind);
    setLatencyThresholdMs(slo.latencyThresholdMs != null ? String(slo.latencyThresholdMs) : "500");
    setTargetPct(String(slo.targetPct));
    setWindowDays(String(slo.windowDays));
    setMinRunsForAlert(String(slo.minRunsForAlert));
    setEnabled(slo.enabled);
  }, [open, slo]);

  const choices = useCheckChoices({
    org,
    project,
    search,
    picked: checkIds,
    enabled: open,
  });
  const pickedChecks = useQuery({
    ...checksByIdQuery(org, project, [], checkIds),
    enabled: open && checkIds.length > 0,
  });
  const knownCheckIds = new Set(choices.checks.map((check) => check.id));
  const missingCheckIds =
    !choices.loading && !pickedChecks.isPending && !pickedChecks.isError
      ? checkIds.filter((id) => !knownCheckIds.has(id))
      : [];

  const update = useAction(
    (body: Schemas["UpdateSloInput"]) => {
      if (!current) throw new Error("No SLO selected.");
      return unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/slos/{slo}", {
          params: { path: { org, project, slo: current.id } },
          body,
        }),
      );
    },
    {
      success: "SLO updated",
      invalidates: [[...keys.org(org), "projects", project, "slos"]],
      inline: true,
    },
  );

  const submit = async () => {
    const { trimmedName, parsedTarget, parsedWindow, parsedMinRuns, parsedThreshold } = validateSloFields({
      name,
      sliKind,
      targetPct,
      windowDays,
      minRunsForAlert,
      latencyThresholdMs,
    });

    await update.mutateAsync({
      name: trimmedName,
      description: description.trim(),
      checkIds,
      sliKind,
      latencyThresholdMs: sliKind === "latency_budget" ? parsedThreshold : null,
      targetPct: parsedTarget,
      windowDays: parsedWindow,
      minRunsForAlert: parsedMinRuns,
      enabled,
    });
  };

  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={current ? `Edit “${current.name}”` : "Edit SLO"}
      description="Update this objective's target, covered checks, or burn-rate alert settings."
      size="lg"
      submitLabel="Save changes"
      errorTitle="SLO not updated"
      onSubmit={submit}
    >
      <Field>
        <FieldLabel htmlFor="slo-edit-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="slo-edit-name"
              placeholder="Checkout availability"
              value={name}
              aria-invalid={Boolean(error)}
              onChange={(event) => setName(event.target.value)}
            />
          )}
        </DialogField>
      </Field>

      <Field>
        <FieldLabel htmlFor="slo-edit-description">Description</FieldLabel>
        <DialogField name="description">
          {(error) => (
            <Textarea
              id="slo-edit-description"
              rows={2}
              placeholder="Optional context on what user journey this objective protects."
              value={description}
              aria-invalid={Boolean(error)}
              onChange={(event) => setDescription(event.target.value)}
            />
          )}
        </DialogField>
      </Field>

      <FieldSet>
        <FieldLegend variant="label">Checks</FieldLegend>
        <DialogField
          name="checkIds"
          description={
            checkIds.length === 0
              ? "Leave empty to include every check in this project."
              : checkIds.length === 1
                ? "Covers 1 selected check."
                : `Covers ${checkIds.length} selected checks.`
          }
        >
          {(error) => (
            <div className="flex flex-col gap-2">
              {missingCheckIds.length > 0 && (
                <div className="flex flex-col gap-1 rounded-md border border-warn/40 bg-warn-subtle p-2">
                  {missingCheckIds.map((id) => (
                    <div key={id} className="flex items-center justify-between gap-2 rounded-sm px-1.5 py-1 text-sm">
                      <span className="min-w-0 truncate text-warn-foreground">
                        Deleted check (<code className="font-mono type-meta">{id.slice(0, 8)}…</code>)
                      </span>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="h-6 shrink-0 px-2 text-xs text-warn-foreground hover:bg-background/40"
                        onClick={() => setCheckIds((prev) => prev.filter((item) => item !== id))}
                      >
                        <X className="size-3" aria-hidden />
                        Remove
                      </Button>
                    </div>
                  ))}
                </div>
              )}
              <SearchField value={search} onChange={setSearch} placeholder="Find a check" label="Find a check" />
              <ScrollArea
                className={cn("h-44 rounded-md border", error && "border-destructive")}
                aria-invalid={Boolean(error)}
              >
                <div className="flex flex-col p-1">
                  {choices.loading && <p className="px-2 py-1.5 text-muted-foreground">Loading checks…</p>}
                  {!choices.loading && choices.checks.length === 0 && (
                    <p className="px-2 py-1.5 text-muted-foreground">
                      {search ? `No checks match “${search}”.` : "No checks in this project yet."}
                    </p>
                  )}
                  {choices.more && (
                    <p className="px-2 py-1.5 type-meta text-faint">More checks match; type to narrow them down.</p>
                  )}
                  {choices.checks.map((check) => {
                    const checked = checkIds.includes(check.id);
                    return (
                      <label
                        key={check.id}
                        className="flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 hover:bg-accent"
                      >
                        <Checkbox
                          checked={checked}
                          onCheckedChange={(on) =>
                            setCheckIds(on ? [...checkIds, check.id] : checkIds.filter((id) => id !== check.id))
                          }
                        />
                        <span className="min-w-0 flex-1 truncate">{check.name}</span>
                        {check.tags.length > 0 && (
                          <span className="truncate type-meta text-faint">{check.tags.join(", ")}</span>
                        )}
                      </label>
                    );
                  })}
                </div>
              </ScrollArea>
            </div>
          )}
        </DialogField>
      </FieldSet>

      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel>SLI kind</FieldLabel>
          <SegmentedControl
            label="SLI kind"
            items={SLI_OPTIONS}
            value={sliKind}
            onChange={(next) => setSliKind(next)}
          />
          <FieldDescription>
            {sliKind === "availability"
              ? "Passing runs count as good; failed or timed-out runs burn budget."
              : "Passing runs finishing within the latency threshold count as good."}
          </FieldDescription>
        </Field>

        {sliKind === "latency_budget" && (
          <Field>
            <FieldLabel htmlFor="slo-edit-latency-ms">Latency threshold (ms)</FieldLabel>
            <DialogField name="latencyThresholdMs">
              {(error) => (
                <Input
                  id="slo-edit-latency-ms"
                  type="number"
                  min={1}
                  step={1}
                  value={latencyThresholdMs}
                  aria-invalid={Boolean(error)}
                  onChange={(event) => setLatencyThresholdMs(event.target.value)}
                />
              )}
            </DialogField>
            <FieldDescription>Runs slower than this count against the error budget.</FieldDescription>
          </Field>
        )}
      </div>

      <div className="grid gap-4 sm:grid-cols-3">
        <Field>
          <FieldLabel htmlFor="slo-edit-target">Target (%)</FieldLabel>
          <DialogField name="targetPct">
            {(error) => (
              <Input
                id="slo-edit-target"
                type="number"
                min={0.01}
                max={99.999}
                step="any"
                value={targetPct}
                aria-invalid={Boolean(error)}
                onChange={(event) => setTargetPct(event.target.value)}
              />
            )}
          </DialogField>
          <FieldDescription>Strictly between 0 and 100.</FieldDescription>
        </Field>

        <Field>
          <FieldLabel htmlFor="slo-edit-window-days">Window (days)</FieldLabel>
          <DialogField name="windowDays">
            {(error) => (
              <Input
                id="slo-edit-window-days"
                type="number"
                min={1}
                max={90}
                step={1}
                value={windowDays}
                aria-invalid={Boolean(error)}
                onChange={(event) => setWindowDays(event.target.value)}
              />
            )}
          </DialogField>
          <FieldDescription>Rolling window (1–90 days).</FieldDescription>
        </Field>

        <Field>
          <FieldLabel htmlFor="slo-edit-min-runs">Min runs for alert</FieldLabel>
          <DialogField name="minRunsForAlert">
            {(error) => (
              <Input
                id="slo-edit-min-runs"
                type="number"
                min={1}
                step={1}
                value={minRunsForAlert}
                aria-invalid={Boolean(error)}
                onChange={(event) => setMinRunsForAlert(event.target.value)}
              />
            )}
          </DialogField>
          <FieldDescription>Minimum judged runs before firing.</FieldDescription>
        </Field>
      </div>

      <div className="flex items-center justify-between gap-4 rounded-md border bg-sunken/40 px-3.5 py-3">
        <div className="space-y-0.5">
          <FieldLabel htmlFor="slo-edit-enabled">Burn-rate alerting enabled</FieldLabel>
          <p className="type-meta text-muted-foreground">
            Disable to pause burn-rate evaluations and alerts without deleting this SLO.
          </p>
        </div>
        <Switch id="slo-edit-enabled" checked={enabled} onCheckedChange={setEnabled} />
      </div>
    </FormDialog>
  );
}

/**
 * Compact clickable SLO status pills for any project SLO covering `checkId`
 * (including project-wide SLOs whose `checkIds` list is empty).
 */
export function CoveringSloPills({
  org,
  project,
  checkId,
  className,
}: {
  org: string;
  project: string;
  checkId: string;
  className?: string;
}) {
  const slos = useQuery(slosQuery(org, project));
  const covering = (slos.data ?? []).filter(
    (slo) => slo.enabled && (slo.checkIds.length === 0 || slo.checkIds.includes(checkId)),
  );
  const visible = covering.slice(0, MAX_COVERING_PILLS);
  const hiddenCount = covering.length - visible.length;
  const statuses = useQueries({
    queries: visible.map((slo) => sloStatusQuery(org, project, slo.id)),
  });

  if (covering.length === 0) return null;

  return (
    <div role="group" aria-label="Covering SLOs" className={cn("flex flex-wrap items-center gap-1.5", className)}>
      {visible.map((slo, index) => {
        const evaluation = statuses[index]?.data?.evaluation;
        const activeSeverity = evaluation?.activeSeverity ?? null;
        const tone: Tone = activeSeverity
          ? SEVERITY_TONE[activeSeverity]
          : evaluation
            ? evaluation.attainmentPct < slo.targetPct
              ? "bad"
              : "ok"
            : "neutral";
        const isTinted = tone === "bad" || tone === "warn";
        const pillClass =
          tone === "bad"
            ? "border-bad/40 bg-bad-subtle text-bad-foreground hover:border-bad/70"
            : tone === "warn"
              ? "border-warn/40 bg-warn-subtle text-warn-foreground hover:border-warn/70"
              : "border-border bg-card text-foreground hover:border-border-strong hover:bg-accent/50";

        return (
          <Link
            key={slo.id}
            to="/$org/$project/slos"
            params={{ org, project }}
            className={cn(
              "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-0.5 type-meta transition-colors tabular-nums focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
              pillClass,
            )}
          >
            <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", DOT[tone])} />
            <span className={isTinted ? undefined : "text-muted-foreground"}>SLO:</span>
            <span className="max-w-[14rem] truncate font-medium">{slo.name}</span>
            <span className={isTinted ? undefined : "text-muted-foreground"}>{formatSloPercent(slo.targetPct)}</span>
            {evaluation && (
              <>
                <span aria-hidden>·</span>
                <span className={cn("font-semibold", tone === "ok" && TEXT.ok)}>
                  {formatSloPercent(evaluation.attainmentPct)}
                </span>
              </>
            )}
          </Link>
        );
      })}
      {hiddenCount > 0 && (
        <Link
          to="/$org/$project/slos"
          params={{ org, project }}
          className="inline-flex items-center rounded-full border border-border bg-card px-2.5 py-0.5 type-meta font-medium text-foreground transition-colors tabular-nums hover:border-border-strong hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        >
          +{count(hiddenCount)}
        </Link>
      )}
    </div>
  );
}

export function SlosPage({ org, project }: { org: string; project: string }) {
  const can = useRights(org);
  const mayEdit = can.project(project, "checks.edit");
  const [createOpen, setCreateOpen] = useCreateDialog();
  const [editing, setEditing] = useState<Slo | null>(null);

  const { data: slos } = useSuspenseQuery(slosQuery(org, project));
  const checkIds = [...new Set(slos.flatMap((slo) => slo.checkIds))];
  const checks = useQuery({
    ...checksByIdQuery(org, project, [], checkIds),
    enabled: checkIds.length > 0,
  });
  const checkNames = new Map((checks.data ?? []).map((check) => [check.id, check.name]));

  const remove = useAction(
    (slo: Slo) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/slos/{slo}", {
          params: { path: { org, project, slo: slo.id } },
        }),
      ),
    {
      success: (_, slo) => `${slo.name} deleted`,
      invalidates: [[...keys.org(org), "projects", project, "slos"]],
      inline: true,
    },
  );

  return (
    <Page>
      <PageHeader
        title="SLOs"
        description="Track availability and latency budgets with multi-window burn-rate alerts across your project's checks."
        actions={
          mayEdit && (
            <Button onClick={() => setCreateOpen(true)}>
              <Plus />
              Create SLO
            </Button>
          )
        }
      />

      {slos.length === 0 ? (
        <Panel>
          <EmptyState
            icon={Target}
            title="No SLOs yet"
            description="Define an availability or latency target to monitor error budgets and Google SRE burn rates."
            action={
              mayEdit && (
                <Button onClick={() => setCreateOpen(true)}>
                  <Plus />
                  Create SLO
                </Button>
              )
            }
          />
        </Panel>
      ) : (
        <div className="flex flex-col gap-4">
          {slos.map((slo) => (
            <SloCard
              key={slo.id}
              org={org}
              project={project}
              slo={slo}
              checkNames={checkNames}
              checksPending={checks.isPending}
              canEdit={mayEdit}
              onEdit={setEditing}
              onDelete={(target) => remove.mutateAsync(target)}
            />
          ))}
        </div>
      )}

      {mayEdit && <CreateSloDialog org={org} project={project} open={createOpen} onOpenChange={setCreateOpen} />}
      {mayEdit && (
        <EditSloDialog
          org={org}
          project={project}
          slo={editing}
          open={editing !== null}
          onOpenChange={(next) => {
            if (!next) setEditing(null);
          }}
        />
      )}
    </Page>
  );
}
