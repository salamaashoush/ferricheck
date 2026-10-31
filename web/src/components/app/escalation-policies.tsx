import { Link } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Pencil, Plus, Siren, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelsQuery, escalationPoliciesQuery, keys, orgQuery } from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { DataTable, Truncate } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { retireServerError, useAppForm } from "#/components/app/form";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { FieldDescription, FieldGroup, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

type Policy = Schemas["EscalationPolicy"];
type Channel = Schemas["Channel"];

/** "Ops Slack at once, then PagerDuty after 15 min". */
export function describeSteps(policy: Policy, channelName: (id: string) => string): string {
  return policy.steps
    .map((step, index) => {
      const who = step.targets.map((target) => channelName(target.channel)).join(" and ");
      const when = step.delayMinutes === 0 ? "at once" : `after ${step.delayMinutes} min`;
      return `${index === 0 ? "" : "then "}${who} ${when}`;
    })
    .join(", ");
}

type StepValues = { delayMinutes: number; channelIds: string[] };
type PolicyValues = { name: string; steps: StepValues[] };

/** `steps.1.targets` from the API is `steps[1].channelIds` in the form. */
const policyField = (field: string) =>
  field.replace(/^steps\.(\d+)\./, "steps[$1].").replace(/\.targets$/, ".channelIds");

function PolicyDialog({
  org,
  channels,
  policy,
  open,
  onOpenChange,
}: {
  org: string;
  channels: Channel[];
  policy?: Policy;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const form = useAppForm({
    defaultValues: {
      name: policy?.name ?? "",
      steps: policy?.steps.map((step) => ({
        delayMinutes: step.delayMinutes,
        channelIds: step.targets.map((target) => target.channel),
      })) ?? [{ delayMinutes: 0, channelIds: channels[0] ? [channels[0].id] : [] }],
    } as PolicyValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      const body = {
        name: value.name,
        repeat: policy?.repeat ?? 0,
        repeatAfterMinutes: policy?.repeatAfterMinutes ?? 30,
        ackTimeoutMinutes: policy?.ackTimeoutMinutes ?? null,
        steps: value.steps.map((step) => ({
          delayMinutes: step.delayMinutes,
          targets: step.channelIds.map((channel) => ({ channel })),
        })),
      };
      await unwrap(
        policy
          ? api.PUT("/api/v1/orgs/{org}/escalation-policies/{id}", {
              params: { path: { org, id: policy.id } },
              body,
            })
          : api.POST("/api/v1/orgs/{org}/escalation-policies", { params: { path: { org } }, body }),
      );
      await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "escalation-policies"] });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={policy ? `Edit ${policy.name}` : "Add an escalation policy"}
      description="Steps page in order; open incidents keep the policy they started with."
      submitLabel={policy ? "Save policy" : "Add policy"}
      errorTitle={policy ? "Policy not saved" : "Policy not added"}
      form={form}
      fieldOf={policyField}
    >
      <FieldGroup>
        <form.AppField name="name">
          {(field) => <field.TextField label="Name" placeholder="Payments on call" />}
        </form.AppField>
        <form.Field name="steps" mode="array">
          {(steps) => (
            <FieldSet>
              <FieldLegend variant="label">Steps</FieldLegend>
              <FieldDescription>
                Each step pages its channels that long after the step before it. Acknowledging stops the rest.
              </FieldDescription>
              {steps.state.value.map((_, index) => (
                <div key={index} className="flex flex-col gap-3 border-t pt-3">
                  <div className="flex items-center gap-2">
                    <span className="w-14 font-medium">Step {index + 1}</span>
                    <form.Field name={`steps[${index}].delayMinutes`}>
                      {(field) => (
                        <>
                          <Input
                            aria-label={`Step ${index + 1} minutes after ${index === 0 ? "opening" : "the step before"}`}
                            type="number"
                            min={0}
                            max={1440}
                            className="w-24"
                            value={field.state.value}
                            onChange={(e) => field.handleChange(Number(e.target.value))}
                            aria-invalid={field.state.meta.errors.length > 0}
                          />
                          <span className="text-muted-foreground">
                            {index === 0 ? "minutes after it opens" : "minutes after the step before"}
                          </span>
                        </>
                      )}
                    </form.Field>
                    {steps.state.value.length > 1 && (
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon"
                        className="ml-auto"
                        onClick={() => steps.removeValue(index)}
                        aria-label={`Remove step ${index + 1}`}
                      >
                        <Trash2 />
                      </Button>
                    )}
                  </div>
                  <form.Subscribe selector={(state) => state.fieldMeta[`steps[${index}].delayMinutes`]}>
                    {(meta) => meta && <Errors meta={meta} />}
                  </form.Subscribe>
                  <form.Field name={`steps[${index}].channelIds`}>
                    {(field) => (
                      <div className="flex flex-col gap-2">
                        <div className="flex flex-wrap gap-x-4 gap-y-2">
                          {channels.map((channel) => (
                            <label key={channel.id} className="flex items-center gap-2">
                              <Checkbox
                                checked={field.state.value.includes(channel.id)}
                                onCheckedChange={(checked) =>
                                  field.handleChange(
                                    checked
                                      ? [...field.state.value, channel.id]
                                      : field.state.value.filter((id) => id !== channel.id),
                                  )
                                }
                              />
                              {channel.name}
                            </label>
                          ))}
                        </div>
                        <Errors meta={field.state.meta} />
                      </div>
                    )}
                  </form.Field>
                </div>
              ))}
              {steps.state.value.length < 10 && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="w-fit"
                  onClick={() => steps.pushValue({ delayMinutes: 15, channelIds: [] })}
                >
                  <Plus /> Step
                </Button>
              )}
              <Errors meta={steps.state.meta} />
            </FieldSet>
          )}
        </form.Field>
      </FieldGroup>
    </FormDialog>
  );
}

/**
 * Who is paged when, the organization's: editable at organization level by
 * those who manage alerting, read-only inside a project with a link to
 * where they change.
 */
export function EscalationPanel({ org, project }: { org: string; project: string | null }) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const { data: policies } = useSuspenseQuery(escalationPoliciesQuery(org));
  const editable = project === null && can.org("alerts.edit");
  const [creating, setCreating] = useCreateDialog();
  const [editing, setEditing] = useState<{ open: boolean; item?: Policy }>({ open: false });
  const remove = useAction(
    (id: string) =>
      unwrap(api.DELETE("/api/v1/orgs/{org}/escalation-policies/{id}", { params: { path: { org, id } } })),
    {
      success: "Policy deleted",
      invalidates: [
        [...keys.org(org), "escalation-policies"],
        [...keys.org(org), "alert-routes"],
      ],
      inline: true,
    },
  );
  const channelName = (id: string) => channels.find((c) => c.id === id)?.name ?? "a deleted channel";
  const add = editable && channels.length > 0 && (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> Add policy
    </Button>
  );
  return (
    <>
      <PanelToolbar
        description={
          project === null ? (
            "Who is paged when, until someone acknowledges. A route sends to a policy instead of a channel to page a second line when nobody responds."
          ) : (
            <>
              {organization.name}'s escalation policies, which this project's routes can start. Read-only here. Change
              them in{" "}
              <Link to="/$org/alerts/escalation" params={{ org }} className="text-link hover:underline">
                {organization.name}'s Alerts
              </Link>
              .
            </>
          )
        }
      >
        {policies.length > 0 && add}
      </PanelToolbar>
      <DataTable
        label="Escalation policies"
        rows={policies}
        rowKey={(p) => p.id}
        empty={
          <EmptyState
            icon={Siren}
            title="No escalation policies yet"
            description={
              channels.length > 0 || project !== null
                ? "A policy pages someone, then a second line after a delay, until the incident is acknowledged."
                : "A policy pages channels in steps until someone acknowledges. Add a channel first: each step pages one."
            }
            action={
              add ||
              (editable && can.org("channels.edit") && (
                <Button asChild size="sm">
                  <Link to="/$org/alerts/channels" params={{ org }} search={{ create: true }}>
                    <Plus /> Add channel
                  </Link>
                </Button>
              ))
            }
          />
        }
        columns={[
          {
            id: "name",
            header: "Policy",
            width: "w-56 max-w-56",
            cell: (policy) => <Truncate className="font-medium">{policy.name}</Truncate>,
          },
          {
            id: "steps",
            header: "Steps",
            grow: true,
            cell: (policy) => (
              <Truncate className="text-muted-foreground">{describeSteps(policy, channelName)}</Truncate>
            ),
          },
          ...(editable
            ? [
                {
                  id: "actions",
                  header: <span className="sr-only">Actions</span>,
                  width: "w-20",
                  cell: (policy: Policy) => (
                    <div className="flex justify-end gap-1">
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={`Edit ${policy.name}`}
                        onClick={() => setEditing({ open: true, item: policy })}
                      >
                        <Pencil />
                      </Button>
                      <ConfirmDialog
                        title={`Delete ${policy.name}?`}
                        description="Open incidents it is paging carry on. A policy a route sends to cannot be deleted."
                        action="Delete policy"
                        onConfirm={() => remove.mutateAsync(policy.id)}
                      >
                        <Button variant="ghost" size="icon-sm" aria-label={`Delete ${policy.name}`}>
                          <Trash2 />
                        </Button>
                      </ConfirmDialog>
                    </div>
                  ),
                },
              ]
            : []),
        ]}
      />
      {editable && (
        <>
          <PolicyDialog org={org} channels={channels} open={creating} onOpenChange={setCreating} />
          <PolicyDialog
            key={editing.item?.id ?? "none"}
            org={org}
            channels={channels}
            policy={editing.item}
            open={editing.open}
            onOpenChange={(open) => setEditing((current) => ({ ...current, open }))}
          />
        </>
      )}
    </>
  );
}
