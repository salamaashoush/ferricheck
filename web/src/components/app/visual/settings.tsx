import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Images } from "lucide-react";
import { useMemo, useState } from "react";
import { ApiError, api, sentence, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, visualBaselinesQuery, visualSettingsQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { ActionError } from "#/components/app/inline-alert";
import { Section } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { Timestamp } from "#/components/app/time";
import { SearchField } from "#/components/app/toolbar";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { useAction } from "#/hooks/use-action";
import { count } from "#/lib/format";
import { testTitle } from "#/lib/suites";

type Settings = Schemas["VisualSettings"];
type Baseline = Schemas["Baseline"];

function Choice({ value, id, title, description }: { value: string; id: string; title: string; description: string }) {
  return (
    <Field orientation="horizontal">
      <RadioGroupItem value={value} id={id} />
      <FieldContent>
        <FieldLabel htmlFor={id} className="font-normal">
          {title}
        </FieldLabel>
        <FieldDescription>{description}</FieldDescription>
      </FieldContent>
    </Field>
  );
}

/**
 * Where a project keeps its screenshot baselines, the branch the others
 * fall back to and merge into, and what a screenshot without a baseline
 * does to its test.
 */
export function VisualSettingsSection({
  org,
  project,
  admin,
  readOnlyHint = "Only this project's admins can change this.",
}: {
  org: string;
  project: string;
  admin: boolean;
  /** Why the card reads only, for someone who may not change it. */
  readOnlyHint?: string;
}) {
  const { data: saved } = useSuspenseQuery(visualSettingsQuery(org, project));
  const [settings, setSettings] = useState<Settings>(saved);
  const [branchError, setBranchError] = useState<string>();
  const changed =
    settings.baselines !== saved.baselines || settings.branch !== saved.branch || settings.missing !== saved.missing;
  const save = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/visual/settings", {
          params: { path: { org, project } },
          body: { ...settings, branch: settings.branch.trim() },
        }),
      ),
    {
      success: "Visual testing settings saved",
      invalidates: [keys.visual(org)],
      onSuccess: (next) => setSettings(next),
      inline: true,
    },
  );
  const managed = settings.baselines === "managed";
  return (
    <div className="flex flex-col gap-8">
      <SettingsCard
        id="visual"
        title="Visual testing"
        description="How toHaveScreenshot comparisons in this project's suites are judged and approved. Browser checks always keep their baselines here."
        hint={admin ? undefined : readOnlyHint}
        readOnly={!admin}
        save={{
          dirty: changed,
          pending: save.isPending,
          label: "Save settings",
          onSave: () => {
            setBranchError(undefined);
            save.mutate(undefined, {
              onError: (error) => {
                if (error instanceof ApiError && error.field === "branch") setBranchError(sentence(error.message));
              },
            });
          },
        }}
      >
        {!branchError && <ActionError action={save} title="Settings not saved" />}
        <FieldSet disabled={!admin}>
          <FieldLegend variant="label">Baselines</FieldLegend>
          <RadioGroup
            value={settings.baselines}
            onValueChange={(value) => setSettings({ ...settings, baselines: value as Settings["baselines"] })}
          >
            <Choice
              value="repository"
              id="baselines-repository"
              title="In the repository"
              description="Suites ship the snapshots they commit. Runs show each comparison; baselines change by committing new ones."
            />
            <Choice
              value="managed"
              id="baselines-managed"
              title="Managed by ferricheck"
              description="Kept per branch and approved in review. A branch falls back to the default branch's baselines until it has its own."
            />
          </RadioGroup>
        </FieldSet>
        <Field data-invalid={branchError ? true : undefined}>
          <FieldLabel htmlFor="visual-branch">Default branch</FieldLabel>
          <Input
            id="visual-branch"
            className="w-56 font-mono"
            value={settings.branch}
            disabled={!admin}
            aria-invalid={branchError ? true : undefined}
            onChange={(event) => setSettings({ ...settings, branch: event.target.value })}
          />
          {branchError ? (
            <FieldError>{branchError}</FieldError>
          ) : (
            <FieldDescription>
              Other branches fall back to its baselines and merge into it; browser checks compare against it.
            </FieldDescription>
          )}
        </Field>
        <FieldSet disabled={!admin || !managed}>
          <FieldLegend variant="label">A screenshot with no baseline</FieldLegend>
          <RadioGroup
            value={settings.missing}
            onValueChange={(value) => setSettings({ ...settings, missing: value as Settings["missing"] })}
          >
            <Choice
              value="new"
              id="missing-new"
              title="Is recorded as new"
              description="The test passes, and the screenshot waits in review to become the baseline."
            />
            <Choice
              value="fail"
              id="missing-fail"
              title="Fails its test"
              description="The test fails until someone approves the screenshot as its baseline."
            />
          </RadioGroup>
        </FieldSet>
      </SettingsCard>
      <ManagedBaselinesSection org={org} project={project} defaultBranch={saved.branch} />
    </div>
  );
}

function ManagedBaselinesSection({
  org,
  project,
  defaultBranch,
}: {
  org: string;
  project: string;
  defaultBranch: string;
}) {
  const [branch, setBranch] = useState("");
  const [search, setSearch] = useState("");
  const activeBranch = branch.trim() || undefined;
  const baselines = useQuery(visualBaselinesQuery(org, project, activeBranch));

  const filtered = useMemo(() => {
    const items = baselines.data ?? [];
    const q = search.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (b) =>
        b.name.toLowerCase().includes(q) ||
        b.file.toLowerCase().includes(q) ||
        b.browser.toLowerCase().includes(q) ||
        b.platform.toLowerCase().includes(q) ||
        b.branch.toLowerCase().includes(q) ||
        testTitle(b.titlePath).toLowerCase().includes(q),
    );
  }, [baselines.data, search]);

  const columns: Column<Baseline>[] = [
    {
      id: "name",
      header: "Baseline",
      grow: true,
      cell: (b) => (
        <div className="min-w-0">
          <Truncate className="font-medium text-foreground">{b.name}</Truncate>
          <Truncate className="type-meta text-muted-foreground">
            {testTitle(b.titlePath)}
            {b.file ? ` · ${b.file}` : ""}
          </Truncate>
        </div>
      ),
    },
    {
      id: "browser",
      header: "Browser",
      width: "w-28",
      cell: (b) => <span className="capitalize">{b.browser}</span>,
    },
    {
      id: "platform",
      header: "Platform",
      width: "w-28",
      hideBelow: "sm",
      cell: (b) => <span className="text-muted-foreground">{b.platform}</span>,
    },
    {
      id: "branch",
      header: "Branch",
      width: "w-32",
      hideBelow: "md",
      cell: (b) => (
        <Badge variant="outline" className="max-w-full truncate font-mono text-[11px] font-normal">
          {b.branch}
        </Badge>
      ),
    },
    {
      id: "size",
      header: "Size",
      align: "end",
      width: "w-24",
      hideBelow: "lg",
      cell: (b) =>
        b.width && b.height ? (
          <span className="font-mono type-meta text-muted-foreground tabular-nums">
            {b.width}×{b.height}
          </span>
        ) : (
          <span className="text-faint">—</span>
        ),
    },
    {
      id: "updated",
      header: "Updated",
      align: "end",
      width: "w-36",
      cell: (b) => (
        <div className="flex flex-col items-end">
          <Timestamp iso={b.approvedAt} className="text-muted-foreground" />
          {b.approvedBy && <span className="max-w-32 truncate type-meta text-faint">{b.approvedBy}</span>}
        </div>
      ),
    },
  ];

  const total = baselines.data?.length ?? 0;

  return (
    <Section
      id="managed-baselines"
      title="Managed baselines"
      description={
        total > 0
          ? `${count(total)} approved ${total === 1 ? "baseline" : "baselines"} on ${activeBranch ?? defaultBranch}.`
          : `Approved screenshot baselines kept for ${activeBranch ?? defaultBranch}.`
      }
    >
      <FilterBar
        active={(search ? 1 : 0) + (branch.trim() ? 1 : 0)}
        onClear={() => {
          setSearch("");
          setBranch("");
        }}
      >
        <SearchField
          value={search}
          onChange={setSearch}
          placeholder="Filter baselines by name, browser, test…"
          label="Filter baselines"
        />
        <Input
          value={branch}
          onChange={(event) => setBranch(event.target.value)}
          placeholder={`Branch (${defaultBranch})`}
          aria-label="Filter by branch"
          className="h-9 w-44 font-mono text-sm"
        />
      </FilterBar>
      <DataTable
        label="Managed baselines"
        rows={filtered}
        rowKey={(b) => b.id}
        loading={baselines.isPending}
        error={baselines.error}
        onRetry={() => void baselines.refetch()}
        columns={columns}
        skeletonRows={4}
        empty={
          total > 0 ? (
            <EmptyState
              variant="inline"
              icon={Images}
              title={`No baselines match “${search}”`}
              action={
                <Button variant="outline" size="sm" onClick={() => setSearch("")}>
                  Clear filter
                </Button>
              }
            />
          ) : (
            <EmptyState
              variant="inline"
              icon={Images}
              title="No managed baselines yet"
              description={`Approve a screenshot comparison on ${activeBranch ?? defaultBranch} to store its baseline here.`}
            />
          )
        }
      />
    </Section>
  );
}
