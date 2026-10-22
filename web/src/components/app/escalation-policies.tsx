import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Pencil, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Section } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { FieldDescription, FieldGroup, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

type Policy = Schemas["EscalationPolicy"];
type Channel = Schemas["Channel"];

/** "Ops Slack at once, then PagerDuty after 15 min". */
export function describeSteps(policy: Policy, channelName: (id: string) => string): string {
  return policy.steps
    .map((step, index) => {
      const who = step.channelIds.length ? step.channelIds.map(channelName).join(" and ") : "nobody";
      const when = step.delayMinutes === 0 ? "at once" : `after ${step.delayMinutes} min`;
      return `${index === 0 ? "" : "then "}${who} ${when}`;
    })
    .join(", ");
}

type StepValues = { delayMinutes: number; channelIds: string[] };
type PolicyValues = { name: string; steps: StepValues[] };

/** `steps.1.delayMinutes` from the API is `steps[1].delayMinutes` in the form. */
const policyField = (field: string) => field.replace(/^steps\.(\d+)\./, "steps[$1].");

function PolicyForm({
  org,
  channels,
  policy,
  onDone,
}: {
  org: string;
  channels: Channel[];
  policy?: Policy;
  onDone: () => void;
}) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: {
      name: policy?.name ?? "",
      steps: policy?.steps.map((step) => ({ ...step, channelIds: [...step.channelIds] })) ?? [
        { delayMinutes: 0, channelIds: channels[0] ? [channels[0].id] : [] },
      ],
    } as PolicyValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      const body = { name: value.name, steps: value.steps };
      try {
        await unwrap(
          policy
            ? api.PUT("/api/v1/orgs/{org}/escalation-policies/{id}", {
                params: { path: { org, id: policy.id } },
                body,
              })
            : api.POST("/api/v1/orgs/{org}/escalation-policies", { params: { path: { org } }, body }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "escalation-policies"] });
        onDone();
      } catch (cause) {
        setError(placeError(form, cause, policyField));
      }
    },
  });
  return (
    <form
      method="post"
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        clearServerErrors(form);
        void form.handleSubmit();
      }}
    >
      <FieldGroup>
        {error && (
          <InlineAlert tone="bad" title="Not saved">
            {error}
          </InlineAlert>
        )}
        <form.AppField name="name">
          {(field) => <field.TextField label="Name" placeholder="Payments on call" />}
        </form.AppField>
        <form.Field name="steps" mode="array">
          {(steps) => (
            <FieldSet>
              <FieldLegend variant="label">Steps</FieldLegend>
              <FieldDescription>
                Each step pages its channels once the incident has been open that long. Acknowledging stops the rest.
              </FieldDescription>
              {steps.state.value.map((_, index) => (
                <div key={index} className="flex flex-col gap-3 border-t pt-3">
                  <div className="flex items-center gap-2">
                    <span className="w-14 font-medium">Step {index + 1}</span>
                    <form.Field name={`steps[${index}].delayMinutes`}>
                      {(field) => (
                        <>
                          <Input
                            aria-label={`Step ${index + 1} minutes after opening`}
                            type="number"
                            min={0}
                            max={1440}
                            className="w-24"
                            value={field.state.value}
                            onChange={(e) => field.handleChange(Number(e.target.value))}
                            aria-invalid={field.state.meta.errors.length > 0}
                          />
                          <span className="text-muted-foreground">minutes after it opens</span>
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
                  onClick={() => {
                    const last = steps.state.value.at(-1)?.delayMinutes ?? 0;
                    steps.pushValue({ delayMinutes: last + 15, channelIds: [] });
                  }}
                >
                  <Plus /> Step
                </Button>
              )}
              <Errors meta={steps.state.meta} />
            </FieldSet>
          )}
        </form.Field>
      </FieldGroup>
      <DialogFooter className="mt-6">
        <Button type="button" variant="outline" onClick={onDone}>
          Cancel
        </Button>
        <form.AppForm>
          <form.SubmitButton>{policy ? "Save policy" : "Add policy"}</form.SubmitButton>
        </form.AppForm>
      </DialogFooter>
    </form>
  );
}

/** The policies table, with the dialog that adds and edits them. */
export function EscalationPolicies({
  org,
  channels,
  policies,
}: {
  org: string;
  channels: Channel[];
  policies: Policy[];
}) {
  const [dialog, setDialog] = useState<{ open: boolean; item?: Policy }>({ open: false });
  const remove = useAction(
    (id: string) =>
      unwrap(api.DELETE("/api/v1/orgs/{org}/escalation-policies/{id}", { params: { path: { org, id } } })),
    {
      success: "Policy deleted",
      invalidates: [
        [...keys.org(org), "escalation-policies"],
        [...keys.org(org), "alert-routes"],
      ],
    },
  );
  const channelName = (id: string) => channels.find((c) => c.id === id)?.name ?? "a deleted channel";
  return (
    <Section
      id="escalation"
      title="Escalation policies"
      description="Who is paged when, until someone acknowledges. Routes send to a policy instead of a channel."
      actions={
        <Button variant="outline" size="sm" disabled={channels.length === 0} onClick={() => setDialog({ open: true })}>
          <Plus /> Add policy
        </Button>
      }
    >
      <Dialog open={dialog.open} onOpenChange={(open) => setDialog((current) => ({ ...current, open }))}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{dialog.item ? `Edit ${dialog.item.name}` : "Add an escalation policy"}</DialogTitle>
            <DialogDescription>
              Steps page in order; open incidents carry on from the step they reached.
            </DialogDescription>
          </DialogHeader>
          {dialog.open && (
            <PolicyForm
              key={dialog.item?.id ?? "new"}
              org={org}
              channels={channels}
              policy={dialog.item}
              onDone={() => setDialog((current) => ({ ...current, open: false }))}
            />
          )}
        </DialogContent>
      </Dialog>
      <DataTable
        label="Escalation policies"
        rows={policies}
        rowKey={(p) => p.id}
        empty={
          <EmptyState
            variant="inline"
            title="No escalation policies."
            description={
              channels.length ? "Add one to page a second line when nobody responds." : "Add a channel first."
            }
          />
        }
        columns={[
          { id: "name", header: "Policy", cell: (policy) => <span className="font-medium">{policy.name}</span> },
          {
            id: "steps",
            header: "Steps",
            grow: true,
            cell: (policy) => (
              <span className="truncate text-muted-foreground">{describeSteps(policy, channelName)}</span>
            ),
          },
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            cell: (policy) => (
              <div className="flex justify-end gap-1">
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={`Edit ${policy.name}`}
                  onClick={() => setDialog({ open: true, item: policy })}
                >
                  <Pencil />
                </Button>
                <Confirm
                  title={`Delete ${policy.name}?`}
                  description="Routes that send to it go with it."
                  action="Delete policy"
                  onConfirm={() => remove.mutate(policy.id)}
                >
                  <Button variant="ghost" size="icon-sm" aria-label={`Delete ${policy.name}`}>
                    <Trash2 />
                  </Button>
                </Confirm>
              </div>
            ),
          },
        ]}
      />
    </Section>
  );
}
