import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { Download, KeyRound } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { dataControlsQuery, encryptionQuery, keys, orgQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { ConfirmDialog } from "#/components/app/dialog";
import { plural } from "#/components/app/locations";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { useServerMeta } from "#/lib/meta";

export const Route = createFileRoute("/_app/$org/settings/data")({
  loader: async ({ context, params }) => {
    const [, organization] = await Promise.all([
      context.queryClient.ensureQueryData(dataControlsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]);
    if (organization.can.includes("organization.edit")) {
      await context.queryClient.ensureQueryData(encryptionQuery(params.org));
    }
  },
  staticData: { crumb: "Data" },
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
  {
    key: "runRetentionDays",
    label: "Run history",
    hint: "Each check's failures, the runs either side of a change of status, and its hourly uptime and latency.",
  },
  {
    key: "artifactRetentionDays",
    label: "Traces, videos and screenshots",
    hint: "A run keeps its summary after these go.",
  },
  { key: "auditRetentionDays", label: "Audit log", hint: "Exported or streamed copies are yours to keep." },
];

type Settings = Schemas["DataSettings"];
type Days = Record<(typeof DAYS)[number]["key"], number | null>;
type Capture = Record<"traceCapture" | "videoCapture", Allowance | null>;

const READ_ONLY = "Only owners and admins can change this.";

const daysOf = (controls: Controls): Days => ({
  runRetentionDays: controls.runRetentionDays ?? null,
  artifactRetentionDays: controls.artifactRetentionDays ?? null,
  auditRetentionDays: controls.auditRetentionDays ?? null,
});

const captureOf = (controls: Controls): Capture => ({
  traceCapture: controls.traceCapture ?? null,
  videoCapture: controls.videoCapture ?? null,
});

/** The API replaces every control at once, so a card sends the saved values of the others beside its own. */
function useSaveControls<T extends Partial<Controls>>(
  org: string,
  controls: Controls,
  success: string,
  commit: (saved: Controls) => void,
) {
  return useAction(
    (changes: T) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/data-controls", {
          params: { path: { org } },
          body: { ...controls, ...changes },
        }),
      ),
    {
      success,
      invalidates: [[...keys.org(org), "data-controls"]],
      onSuccess: (saved) => commit(saved.controls),
      inline: true,
    },
  );
}

function Retention({ org, settings, admin }: { org: string; settings: Settings; admin: boolean }) {
  const { plans } = useServerMeta();
  const { controls, plan, effective } = settings;
  const { draft, update, dirty, commit } = useDraft(daysOf(controls));
  const save = useSaveControls<Days>(org, controls, "Retention saved", (saved) => commit(daysOf(saved)));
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
  return (
    <SettingsCard
      title="Retention"
      description={
        plans
          ? "Anything older is deleted every hour. Blank keeps the plan's maximum."
          : "Anything older is deleted every hour. Blank keeps the server limit."
      }
      collapsible
      summary={[
        `Runs ${draft.runRetentionDays ?? limitOf.runRetentionDays}d`,
        `Artifacts ${draft.artifactRetentionDays ?? limitOf.artifactRetentionDays}d`,
        `Audit ${draft.auditRetentionDays ?? limitOf.auditRetentionDays}d`,
      ]}
      hint={admin ? undefined : READ_ONLY}
      readOnly={!admin}
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(draft) }}
      error={save.error}
      errorTitle="Retention not saved"
    >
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
              value={draft[key] ?? ""}
              onChange={(event) => update({ [key]: event.target.value === "" ? null : Number(event.target.value) })}
            />
            <span className="text-muted-foreground">days</span>
          </div>
          <FieldDescription>
            {hint}
            {key === "runRetentionDays" && ` Every run is kept for the first ${effective.runDetailDays} days.`} Now{" "}
            {nowOf[key]} days; {plans ? `your plan allows ${limitOf[key]}` : `maximum allowed is ${limitOf[key]}`}.
          </FieldDescription>
        </Field>
      ))}
    </SettingsCard>
  );
}

function CaptureLimits({ org, settings, admin }: { org: string; settings: Settings; admin: boolean }) {
  const { plans } = useServerMeta();
  const { controls, plan } = settings;
  const { draft, update, dirty, commit } = useDraft(captureOf(controls));
  const save = useSaveControls<Capture>(org, controls, "Capture limits saved", (saved) => commit(captureOf(saved)));
  const labelOf = (value: Allowance | null, max: Allowance) =>
    ALLOWANCES.find((a) => a.value === (value ?? max))?.label ?? value ?? max;
  return (
    <SettingsCard
      title="Capture"
      description="The most any check may keep, tests included. Checks asking for more are refused when saved, and held to it when they run."
      collapsible
      summary={[
        `Traces: ${labelOf(draft.traceCapture, plan.trace)}`,
        `Video: ${labelOf(draft.videoCapture, plan.video)}`,
      ]}
      hint={admin ? undefined : READ_ONLY}
      readOnly={!admin}
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(draft) }}
      error={save.error}
      errorTitle="Capture limits not saved"
    >
      {(
        [
          { key: "traceCapture", label: "Traces", max: plan.trace },
          { key: "videoCapture", label: "Video", max: plan.video },
        ] as const
      ).map(({ key, label, max }) => (
        <Field key={key}>
          <FieldLabel>{label}</FieldLabel>
          <Select
            value={draft[key] ?? PLAN}
            disabled={!admin}
            onValueChange={(value) => update({ [key]: value === PLAN ? null : (value as Allowance) })}
          >
            <SelectTrigger aria-label={label} className="w-full sm:w-64">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value={PLAN}>
                {plans ? "As the plan allows" : "Maximum allowed"} (
                {ALLOWANCES.find((a) => a.value === max)?.label.toLowerCase()})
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
    </SettingsCard>
  );
}

/** Whether browser sessions keep a replay: a switch that takes effect at once. */
function SessionReplays({ org, settings, admin }: { org: string; settings: Settings; admin: boolean }) {
  const { controls } = settings;
  const save = useAction(
    (sessionReplays: boolean) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/data-controls", {
          params: { path: { org } },
          body: { ...controls, sessionReplays: sessionReplays ? null : false },
        }),
      ),
    {
      success: (saved) =>
        saved.controls.sessionReplays === false ? "Sessions keep no replays" : "Sessions keep replays",
      invalidates: [[...keys.org(org), "data-controls"]],
    },
  );
  const keeping = controls.sessionReplays !== false;
  return (
    <SettingsCard
      title="Browser sessions"
      description="A session's replay is its frames, the pages it visited, its console and its network, without bodies, kept as long as the session (30 days)."
      collapsible
      summary={[keeping ? "Replays on" : "Replays off"]}
      hint={admin ? undefined : READ_ONLY}
      readOnly={!admin}
    >
      <Field orientation="horizontal">
        <Switch
          id="session-replays"
          checked={keeping}
          disabled={!admin || save.isPending}
          onCheckedChange={(checked) => save.mutate(checked)}
        />
        <FieldLabel htmlFor="session-replays">Keep replays of browser sessions</FieldLabel>
      </Field>
      <FieldDescription>
        Turn off for teams that drive pages with personal data. A session can also be opened to keep none.
      </FieldDescription>
    </SettingsCard>
  );
}

/** The organization's own data key, which seals its secrets, and rotating it. */
function Encryption({ org }: { org: string }) {
  const { data } = useSuspenseQuery(encryptionQuery(org));
  const rotate = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/encryption/rotate", { params: { path: { org } } })),
    { success: "A new key seals from now on", invalidates: [[...keys.org(org), "encryption"]], inline: true },
  );
  return (
    <SettingsCard
      title="Encryption"
      description="Secret variables, browser files, channel settings and other credentials are encrypted with a key of this organization's own. Rotate it if you think it may have leaked."
      collapsible
      summary={[data.rotation ? "Rotating key" : data.keyCreatedAt ? "Active key" : "No key yet"]}
      hint={
        data.rotation
          ? `Moving ${plural(data.rotation.valuesLeft, "value")} to the new key.`
          : "Everything moves to the new key in the background; checks keep running."
      }
      actions={
        <ConfirmDialog
          title="Rotate the encryption key?"
          description="A new key encrypts everything from now on, and what the current key encrypted moves to it within minutes. Nothing stops running, and no value changes."
          action="Rotate key"
          destructive={false}
          onConfirm={() => rotate.mutateAsync(undefined)}
        >
          <Button size="sm" variant="outline" disabled={Boolean(data.rotation)}>
            <KeyRound /> Rotate key
          </Button>
        </ConfirmDialog>
      }
    >
      <p className="text-muted-foreground">
        {data.keyCreatedAt ? (
          <>
            The current key was made <Timestamp iso={data.keyCreatedAt} />.
          </>
        ) : (
          "No key yet: one is made with the first secret."
        )}
      </p>
    </SettingsCard>
  );
}

function Data() {
  const { org } = Route.useParams();
  const { plans } = useServerMeta();
  const { data: settings } = useSuspenseQuery(dataControlsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = organization.can.includes("organization.edit");
  return (
    <>
      <PageHeader
        title="Data"
        description={
          plans
            ? "What ferricheck keeps for this organization and for how long, within what your plan allows."
            : "What ferricheck keeps for this organization and for how long, within the server limit."
        }
      />
      <Retention org={org} settings={settings} admin={admin} />
      <CaptureLimits org={org} settings={settings} admin={admin} />
      <SessionReplays org={org} settings={settings} admin={admin} />
      {admin && <Encryption org={org} />}
      <SettingsCard
        title="Export"
        description="Everything the organization holds, as JSON Lines: checks and their history, alerting, incidents, status pages, members, keys, runs and the audit log. Secret values, tokens and channel credentials stay out."
        collapsible
        summary={["JSON Lines"]}
        hint={admin ? undefined : "Only owners and admins can download it."}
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
      </SettingsCard>
    </>
  );
}
