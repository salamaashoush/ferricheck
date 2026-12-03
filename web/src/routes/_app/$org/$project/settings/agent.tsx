import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { agentSettingsQuery, keys, projectsQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { RadioCards } from "#/components/app/radio-cards";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { InputGroup, InputGroupAddon, InputGroupInput, InputGroupText } from "#/components/ui/input-group";
import { Switch } from "#/components/ui/switch";
import { AUTONOMY } from "#/lib/agent";
import { findProject } from "#/lib/projects";

export const Route = createFileRoute("/_app/$org/$project/settings/agent")({
  staticData: { crumb: "Agent" },
  loader: ({ context, params }) => context.queryClient.ensureQueryData(agentSettingsQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: AgentSettings,
});

type Settings = Schemas["AgentSettings"];
type Budget = Schemas["AgentBudget"];

const READ_ONLY = "Only the project's admins can change this.";

/**
 * Saves the project's agent settings with `change` over what is saved, so
 * each card saves its own fields and leaves the others as they are.
 */
function useSave<T>(org: string, project: string, settings: Settings, change: (draft: T) => Partial<Settings>) {
  return useAction(
    (draft: T) => {
      const next = { ...settings, ...change(draft) };
      return unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/agent-settings", {
          params: { path: { org, project } },
          body: {
            incidents: next.incidents,
            autonomy: next.autonomy,
            authorBudget: next.authorBudget,
            incidentBudget: next.incidentBudget,
          },
        }),
      );
    },
    { success: "Agent settings saved", invalidates: [keys.agentRuns(org)], inline: true },
  );
}

function AgentSettings() {
  const { org, project: slug } = Route.useParams();
  const { data: settings } = useSuspenseQuery(agentSettingsQuery(org, slug));
  const project = findProject(useSuspenseQuery(projectsQuery(org)).data, slug);
  const admin = !!project?.can.includes("project.edit");
  const props = { org, project: slug, settings, admin };
  return (
    <>
      <PageHeader
        title="Agent"
        description="When the agent works this project's incidents, what it may do without asking, and how much one run may use."
      />
      <IncidentsCard {...props} />
      <AutonomyCard {...props} />
      <BudgetsCard {...props} />
    </>
  );
}

type CardProps = { org: string; project: string; settings: Settings; admin: boolean };

function IncidentsCard({ org, project, settings, admin }: CardProps) {
  const { draft, setDraft, dirty, commit } = useDraft(settings.incidents);
  const save = useSave(org, project, settings, (incidents: boolean) => ({ incidents }));
  return (
    <SettingsCard
      title="Incidents"
      description="The agent investigates each incident as it opens: it reads the failing runs, retries the check, compares what changed and posts its findings on the timeline. It never starts while the check is muted or in maintenance."
      collapsible
      summary={[draft ? "Auto-investigate on" : "Off"]}
      hint={admin ? undefined : READ_ONLY}
      readOnly={!admin}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () => save.mutate(draft, { onSuccess: (s) => commit(s.incidents) }),
      }}
      error={save.error}
      errorTitle="Agent settings not saved"
    >
      <Field orientation="horizontal" className="justify-between">
        <FieldLabel htmlFor="agent-incidents">Investigate incidents as they open</FieldLabel>
        <Switch id="agent-incidents" checked={draft} disabled={!admin} onCheckedChange={setDraft} />
      </Field>
    </SettingsCard>
  );
}

function AutonomyCard({ org, project, settings, admin }: CardProps) {
  const { draft, setDraft, dirty, commit } = useDraft(settings.autonomy);
  const save = useSave(org, project, settings, (autonomy: Settings["autonomy"]) => ({ autonomy }));
  return (
    <SettingsCard
      title="Autonomy"
      description="What the incident agent does on its own. Anything beyond it waits as a proposal for a person to approve. Deleting checks and anything a customer reads always wait below Full."
      collapsible
      summary={[AUTONOMY[draft].label]}
      hint={admin ? undefined : READ_ONLY}
      readOnly={!admin}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () => save.mutate(draft, { onSuccess: (s) => commit(s.autonomy) }),
      }}
      error={save.error}
      errorTitle="Agent settings not saved"
    >
      <RadioCards
        legend="Autonomy"
        hideLegend
        name="agent-autonomy"
        value={draft}
        onValueChange={setDraft}
        disabled={!admin}
        options={(Object.keys(AUTONOMY) as Settings["autonomy"][]).map((value) => ({
          value,
          title: AUTONOMY[value].label,
          description: AUTONOMY[value].description,
        }))}
      />
    </SettingsCard>
  );
}

type Budgets = { authorBudget: Budget; incidentBudget: Budget };

function BudgetsCard({ org, project, settings, admin }: CardProps) {
  const saved: Budgets = { authorBudget: settings.authorBudget, incidentBudget: settings.incidentBudget };
  const { draft, update, dirty, commit } = useDraft(saved);
  const save = useSave(org, project, settings, (budgets: Budgets) => budgets);
  const ceiling = settings.ceiling;
  return (
    <SettingsCard
      title="Budgets"
      description="What one run may use before it stops. A run that reaches one stops and says which."
      collapsible
      summary={[
        `Author: ${draft.authorBudget.turns} turns · $${(draft.authorBudget.cents / 100).toFixed(2)}`,
        `Incident: ${draft.incidentBudget.turns} turns · $${(draft.incidentBudget.cents / 100).toFixed(2)}`,
      ]}
      hint={
        admin
          ? `The plan allows at most ${ceiling.turns} turns, ${ceiling.minutes} minutes and $${(ceiling.cents / 100).toFixed(2)} a run.`
          : READ_ONLY
      }
      readOnly={!admin}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(draft, {
            onSuccess: (s) => commit({ authorBudget: s.authorBudget, incidentBudget: s.incidentBudget }),
          }),
      }}
      error={save.error}
      errorTitle="Agent settings not saved"
    >
      <FieldGroup className="grid gap-6 md:grid-cols-2">
        <BudgetFields
          legend="Writing a check"
          id="author"
          budget={draft.authorBudget}
          ceiling={ceiling}
          disabled={!admin}
          onChange={(authorBudget) => update({ authorBudget })}
        />
        <BudgetFields
          legend="Working an incident"
          id="incident"
          budget={draft.incidentBudget}
          ceiling={ceiling}
          disabled={!admin}
          onChange={(incidentBudget) => update({ incidentBudget })}
        />
      </FieldGroup>
    </SettingsCard>
  );
}

function BudgetFields({
  legend,
  id,
  budget,
  ceiling,
  disabled,
  onChange,
}: {
  legend: string;
  id: string;
  budget: Budget;
  ceiling: Budget;
  disabled: boolean;
  onChange: (budget: Budget) => void;
}) {
  const field = (key: keyof Budget, label: string, unit: string, scale = 1) => (
    <Field>
      <FieldLabel htmlFor={`${id}-${key}`}>{label}</FieldLabel>
      <InputGroup className="max-w-48">
        {key === "cents" && (
          <InputGroupAddon>
            <InputGroupText>$</InputGroupText>
          </InputGroupAddon>
        )}
        <InputGroupInput
          id={`${id}-${key}`}
          type="number"
          inputMode={key === "cents" ? "decimal" : "numeric"}
          min={scale === 1 ? 1 : 0.01}
          step={scale === 1 ? 1 : 0.01}
          max={ceiling[key] / scale}
          value={budget[key] / scale}
          disabled={disabled}
          onChange={(e) => onChange({ ...budget, [key]: Math.max(0, Math.round(Number(e.target.value) * scale)) })}
        />
        {unit && (
          <InputGroupAddon align="inline-end">
            <InputGroupText>{unit}</InputGroupText>
          </InputGroupAddon>
        )}
      </InputGroup>
    </Field>
  );
  return (
    <FieldSet>
      <FieldLegend variant="label">{legend}</FieldLegend>
      <FieldDescription>Each run of this kind.</FieldDescription>
      <div className="flex flex-col gap-3">
        {field("turns", "Turns", "turns")}
        {field("minutes", "Time", "min")}
        {field("cents", "Model cost", "", 100)}
      </div>
    </FieldSet>
  );
}
