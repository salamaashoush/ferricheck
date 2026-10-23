import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Download } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { dataControlsQuery, keys, orgQuery } from "#/api/queries";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { ActionError } from "#/components/app/inline-alert";

export const Route = createFileRoute("/_app/$org/settings/data")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(dataControlsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  staticData: { crumb: "Data" },
  head: () => ({ meta: [{ title: "Data · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Data,
});

type Allowance = Schemas["Allowance"];
type Controls = Schemas["DataControls"];

const ALLOWANCES: { value: Allowance; label: string }[] = [
  { value: "never", label: "Never" },
  { value: "on_failure", label: "On failure or retry" },
  { value: "always", label: "On every run" },
];
const RANK: Record<Allowance, number> = { never: 0, on_failure: 1, always: 2 };
const PLAN = "plan";

const DAYS: {
  key: "runRetentionDays" | "artifactRetentionDays" | "auditRetentionDays";
  label: string;
  hint: string;
}[] = [
  { key: "runRetentionDays", label: "Runs", hint: "Raw results; hourly rollups and reports outlive them." },
  {
    key: "artifactRetentionDays",
    label: "Traces, videos and screenshots",
    hint: "A run keeps its summary after these go.",
  },
  { key: "auditRetentionDays", label: "Audit log", hint: "Exported or streamed copies are yours to keep." },
];

function Data() {
  const { org } = Route.useParams();
  const { data: settings } = useSuspenseQuery(dataControlsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = organization.role === "owner" || organization.role === "admin";
  const { plan, effective } = settings;
  const [controls, setControls] = useState<Controls>(settings.controls);
  const limitOf = {
    runRetentionDays: plan.retentionDays,
    artifactRetentionDays: plan.artifactDays,
    auditRetentionDays: plan.auditDays,
  };
  const nowOf = {
    runRetentionDays: effective.retentionDays,
    artifactRetentionDays: effective.artifactDays,
    auditRetentionDays: effective.auditDays,
  };
  // Each section saves the same controls; which one asked says where a failure shows.
  const save = useAction(
    (_section: "retention" | "capture") =>
      unwrap(api.PUT("/api/v1/orgs/{org}/data-controls", { params: { path: { org } }, body: controls })),
    {
      success: "Saved",
      invalidates: [[...keys.org(org), "data-controls"]],
      onSuccess: (saved) => setControls(saved.controls),
      inline: true,
    },
  );

  return (
    <Narrow>
      <PageHeader
        title="Data"
        description="What ferricheck keeps for this organization and for how long, within what your plan allows."
      />
      <FormSection
        title="Retention"
        description="Anything older is deleted every hour. Blank keeps the plan's maximum."
        actions={
          admin && (
            <Button size="sm" disabled={save.isPending} onClick={() => save.mutate("retention")}>
              Save
            </Button>
          )
        }
      >
        {save.variables === "retention" && <ActionError action={save} title="Retention not saved" />}
        {DAYS.map(({ key, label, hint }) => (
          <Field key={key}>
            <FieldLabel htmlFor={key}>{label}</FieldLabel>
            <div className="flex items-center gap-2">
              <Input
                id={key}
                type="number"
                inputMode="numeric"
                min={1}
                max={limitOf[key]}
                placeholder={String(limitOf[key])}
                className="w-28"
                disabled={!admin}
                value={controls[key] ?? ""}
                onChange={(event) =>
                  setControls({ ...controls, [key]: event.target.value === "" ? null : Number(event.target.value) })
                }
              />
              <span className="text-muted-foreground">days</span>
            </div>
            <FieldDescription>
              {hint} Now {nowOf[key]} days; your plan allows {limitOf[key]}.
            </FieldDescription>
          </Field>
        ))}
      </FormSection>

      <FormSection
        title="Capture"
        description="The most any check may keep, tests included. Checks asking for more are refused when saved, and held to it when they run."
        actions={
          admin && (
            <Button size="sm" disabled={save.isPending} onClick={() => save.mutate("capture")}>
              Save
            </Button>
          )
        }
      >
        {save.variables === "capture" && <ActionError action={save} title="Capture limits not saved" />}
        {(
          [
            { key: "traceCapture", label: "Traces", max: plan.trace },
            { key: "videoCapture", label: "Video", max: plan.video },
          ] as const
        ).map(({ key, label, max }) => (
          <Field key={key}>
            <FieldLabel>{label}</FieldLabel>
            <Select
              value={controls[key] ?? PLAN}
              disabled={!admin}
              onValueChange={(value) =>
                setControls({ ...controls, [key]: value === PLAN ? null : (value as Allowance) })
              }
            >
              <SelectTrigger aria-label={label} className="w-full sm:w-64">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={PLAN}>
                  As the plan allows ({ALLOWANCES.find((a) => a.value === max)?.label.toLowerCase()})
                </SelectItem>
                {ALLOWANCES.filter((a) => RANK[a.value] <= RANK[max]).map((a) => (
                  <SelectItem key={a.value} value={a.value}>
                    {a.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </Field>
        ))}
      </FormSection>

      <FormSection
        title="Export"
        description="Everything the organization holds, as JSON Lines: checks and their history, alerting, incidents, status pages, members, keys, runs and the audit log. Secret values, tokens and channel credentials stay out."
        actions={
          admin && (
            <Button size="sm" variant="outline" asChild>
              <a href={`/api/v1/orgs/${org}/data-export`} download>
                <Download /> Download export
              </a>
            </Button>
          )
        }
      >
        <p className="text-muted-foreground">
          Artifacts are listed on their runs rather than included. Deleting the organization, on the General page,
          removes them from storage too.
        </p>
      </FormSection>
    </Narrow>
  );
}
