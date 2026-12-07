import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Flame, Plus, Target, Trash2 } from "lucide-react";
import { useState } from "react";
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
import { Field, FieldDescription, FieldError, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { ScrollArea } from "#/components/ui/scroll-area";
import { Skeleton } from "#/components/ui/skeleton";
import { Textarea } from "#/components/ui/textarea";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { useAction } from "#/hooks/use-action";
import { useCheckChoices } from "#/hooks/use-check-choices";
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
  canEdit,
  onDelete,
}: {
  org: string;
  project: string;
  slo: Slo;
  checkNames: Map<string, string>;
  canEdit: boolean;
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

  const coveredLabel =
    slo.checkIds.length === 0
      ? "All project checks"
      : slo.checkIds.length <= 2
        ? slo.checkIds.map((id) => checkNames.get(id) ?? "Deleted check").join(", ")
        : `${slo.checkIds.length} checks`;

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
            <p className="type-meta text-muted-foreground">
              Scope: <span className="text-foreground">{coveredLabel}</span>
              {" · "}
              Min runs to alert: <span className="tabular-nums">{count(slo.minRunsForAlert)}</span>
              {status.data?.evaluatedAt && (
                <>
                  {" · "}
                  Evaluated <Timestamp iso={status.data.evaluatedAt} />
                </>
              )}
            </p>
          </div>
          {canEdit && (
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
  const [validationError, setValidationError] = useState<string>();

  const choices = useCheckChoices({ org, project, search, picked: checkIds, enabled: open });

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
    setValidationError(undefined);
  };

  const handleOpenChange = (next: boolean) => {
    if (!next) resetForm();
    onOpenChange(next);
  };

  const submit = async () => {
    setValidationError(undefined);
    const trimmedName = name.trim();
    if (!trimmedName) {
      setValidationError("Enter a name for this SLO.");
      throw new Error("Name is required.");
    }
    const parsedTarget = Number(targetPct);
    if (!Number.isFinite(parsedTarget) || parsedTarget <= 0 || parsedTarget >= 100) {
      setValidationError("Target attainment must be strictly between 0 and 100 (for example, 99.9).");
      throw new Error("Target attainment must be between 0 and 100.");
    }
    const parsedWindow = Number.parseInt(windowDays, 10);
    if (!Number.isFinite(parsedWindow) || parsedWindow < 1 || parsedWindow > 90) {
      setValidationError("Rolling window must be between 1 and 90 days.");
      throw new Error("Window days must be between 1 and 90.");
    }
    const parsedMinRuns = Number.parseInt(minRunsForAlert, 10);
    if (!Number.isFinite(parsedMinRuns) || parsedMinRuns < 1) {
      setValidationError("Minimum runs for alert must be at least 1.");
      throw new Error("Minimum runs for alert must be at least 1.");
    }
    let parsedThreshold: number | null = null;
    if (sliKind === "latency_budget") {
      parsedThreshold = Number.parseInt(latencyThresholdMs, 10);
      if (!Number.isFinite(parsedThreshold) || parsedThreshold < 1) {
        setValidationError("Latency threshold must be a positive number of milliseconds.");
        throw new Error("Latency threshold is required.");
      }
    }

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
      {validationError && <FieldError>{validationError}</FieldError>}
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
        <SearchField value={search} onChange={setSearch} placeholder="Find a check" label="Find a check" />
        <ScrollArea className="h-44 rounded-md border">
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
        <FieldDescription>
          {checkIds.length === 0
            ? "Leave empty to include every check in this project."
            : checkIds.length === 1
              ? "Covers 1 selected check."
              : `Covers ${checkIds.length} selected checks.`}
        </FieldDescription>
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

export function SlosPage({ org, project }: { org: string; project: string }) {
  const can = useRights(org);
  const mayEdit = can.project(project, "checks.edit");
  const [createOpen, setCreateOpen] = useState(false);

  const { data: slos } = useSuspenseQuery(slosQuery(org, project));
  const checkIds = [...new Set(slos.flatMap((slo) => slo.checkIds))];
  const checks = useQuery({ ...checksByIdQuery(org, project, [], checkIds), enabled: checkIds.length > 0 });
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
              canEdit={mayEdit}
              onDelete={(target) => remove.mutateAsync(target)}
            />
          ))}
        </div>
      )}

      {mayEdit && <CreateSloDialog org={org} project={project} open={createOpen} onOpenChange={setCreateOpen} />}
    </Page>
  );
}
