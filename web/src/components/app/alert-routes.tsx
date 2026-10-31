import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";
import { Pencil, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksQuery, keys } from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { retireServerError, useAppForm } from "#/components/app/form";
import { DeployBadge, ManagedByDeploy } from "#/components/app/managed-by-deploy";
import { SettingsCard } from "#/components/app/settings";
import { statusLabel } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Route = Schemas["Route"];

type RouteValues = { target: string; scope: string; tags: string; events: string[]; remind: string };

const REMINDERS = [
  { value: "off", label: "Never" },
  { value: "15", label: "Every 15 minutes" },
  { value: "30", label: "Every 30 minutes" },
  { value: "60", label: "Every hour" },
  { value: "120", label: "Every 2 hours" },
];

function tagList(value: string): string[] {
  return value
    .split(",")
    .map((tag) => tag.trim())
    .filter(Boolean);
}

/** Only the tags input shows its own error; the rest go to the form's alert. */
const routeField = (field: string) => (field === "tags" ? "tags" : undefined);

/**
 * Adds or edits a route. With `project` it is that project's, covering its
 * checks: every one, those with some tags, or one of them. Without, it is
 * the organization's, covering every project's checks or those with some
 * tags.
 */
export function RouteDialog({
  org,
  channels,
  policies,
  route,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  channels: Schemas["Channel"][];
  policies: Schemas["EscalationPolicy"][];
  route?: Route;
  project?: Schemas["Project"];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const checks = useQuery({ ...checksQuery(org, project?.slug ?? ""), enabled: open && Boolean(project) });
  const firstTarget = channels[0] ? `channel:${channels[0].id}` : policies[0] ? `policy:${policies[0].id}` : "";
  const form = useAppForm({
    defaultValues: {
      target: route?.policyId
        ? `policy:${route.policyId}`
        : route?.channelId
          ? `channel:${route.channelId}`
          : firstTarget,
      scope: route?.checkId ? `check:${route.checkId}` : route?.tags.length ? "tags" : "all",
      tags: route?.tags.join(", ") ?? "",
      events: route?.events ?? ["opened", "resolved"],
      remind: route?.remindMinutes ? String(route.remindMinutes) : "off",
    } satisfies RouteValues as RouteValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      const body = {
        channelId: value.target.startsWith("channel:") ? value.target.slice(8) : null,
        policyId: value.target.startsWith("policy:") ? value.target.slice(7) : null,
        checkId: value.scope.startsWith("check:") ? value.scope.slice(6) : null,
        tags: value.scope === "tags" ? tagList(value.tags) : [],
        events: value.events,
        remindMinutes: value.remind === "off" ? null : Number(value.remind),
      };
      if (project) {
        const path = { org, project: project.slug };
        await unwrap(
          route
            ? api.PUT("/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", {
                params: { path: { ...path, id: route.id } },
                body,
              })
            : api.POST("/api/v1/orgs/{org}/projects/{project}/alert-routes", { params: { path }, body }),
        );
      } else {
        await unwrap(
          route
            ? api.PUT("/api/v1/orgs/{org}/alert-routes/{id}", { params: { path: { org, id: route.id } }, body })
            : api.POST("/api/v1/orgs/{org}/alert-routes", { params: { path: { org } }, body }),
        );
      }
      await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "alert-routes"] });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={route ? "Edit route" : "Route incidents"}
      description="Which checks' incidents go to a channel or an escalation policy, and when."
      submitLabel={route ? "Save route" : "Add route"}
      errorTitle={route ? "Route not saved" : "Route not added"}
      form={form}
      fieldOf={routeField}
    >
      <FieldGroup>
        {route?.key && <ManagedByDeploy deployKey={route.key} />}
        <form.Field name="target">
          {(field) => (
            <Field>
              <FieldLabel>Send to</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Send to">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {channels.map((c) => (
                    <SelectItem key={c.id} value={`channel:${c.id}`}>
                      {c.name}
                    </SelectItem>
                  ))}
                  {policies.map((p) => (
                    <SelectItem key={p.id} value={`policy:${p.id}`}>
                      Escalation: {p.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          )}
        </form.Field>
        <form.Field name="scope">
          {(field) => (
            <Field>
              <FieldLabel>For</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="For">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">
                    {project ? `Every check in ${project.name}` : "Every project's checks"}
                  </SelectItem>
                  <SelectItem value="tags">
                    {project ? "Its checks with a tag" : "Checks with a tag, in any project"}
                  </SelectItem>
                  {checks.data?.map((c) => (
                    <SelectItem key={c.id} value={`check:${c.id}`}>
                      Check: {c.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </Field>
          )}
        </form.Field>
        <form.Subscribe selector={(state) => state.values.scope}>
          {(scope) =>
            scope === "tags" && (
              <form.AppField
                name="tags"
                validators={{ onSubmit: ({ value }) => (tagList(value).length ? undefined : "Name at least one tag.") }}
              >
                {(field) => (
                  <field.TextField
                    label="Tags"
                    placeholder="payments, billing"
                    description="Checks carrying any of these. Comma separated."
                  />
                )}
              </form.AppField>
            )
          }
        </form.Subscribe>
        <form.Field
          name="events"
          validators={{ onSubmit: ({ value }) => (value.length === 0 ? "Pick at least one event." : undefined) }}
        >
          {(field) => (
            <FieldSet>
              <FieldLegend variant="label">When</FieldLegend>
              <div className="flex flex-wrap gap-4">
                {["opened", "acknowledged", "resolved"].map((event) => (
                  <label key={event} className="flex items-center gap-2">
                    <Checkbox
                      checked={field.state.value.includes(event)}
                      onCheckedChange={(checked) =>
                        field.handleChange(
                          checked ? [...field.state.value, event] : field.state.value.filter((e) => e !== event),
                        )
                      }
                    />
                    {statusLabel(event)}
                  </label>
                ))}
              </div>
              <Errors meta={field.state.meta} />
            </FieldSet>
          )}
        </form.Field>
        <form.Field name="remind">
          {(field) => (
            <Field>
              <FieldLabel>Remind</FieldLabel>
              <Select value={field.state.value} onValueChange={field.handleChange}>
                <SelectTrigger aria-label="Remind">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {REMINDERS.map((r) => (
                    <SelectItem key={r.value} value={r.value}>
                      {r.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>
                Repeats the alert while the incident is open and nobody has acknowledged it.
              </FieldDescription>
            </Field>
          )}
        </form.Field>
      </FieldGroup>
    </FormDialog>
  );
}

/**
 * Routes as a settings card: where each sends, for which checks and when.
 * `project` makes them that project's (or, `inherited`, the organization's
 * shown in it); `editable` adds, edits and deletes them.
 */
export function RoutesCard({
  org,
  routes,
  channels,
  policies,
  title,
  description,
  editable,
  project,
  inherited = false,
  hint,
  empty,
}: {
  org: string;
  routes: Route[];
  channels: Schemas["Channel"][];
  policies: Schemas["EscalationPolicy"][];
  title: string;
  description: ReactNode;
  editable: boolean;
  project?: Schemas["Project"];
  inherited?: boolean;
  hint?: ReactNode;
  empty?: ReactNode;
}) {
  const owner = inherited ? undefined : project;
  const checks = useQuery({ ...checksQuery(org, owner?.slug ?? ""), enabled: Boolean(owner) });
  const [dialog, setDialog] = useState<{ open: boolean; item?: Route }>({ open: false });
  const remove = useAction(
    (id: string) =>
      unwrap(
        owner
          ? api.DELETE("/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", {
              params: { path: { org, project: owner.slug, id } },
            })
          : api.DELETE("/api/v1/orgs/{org}/alert-routes/{id}", { params: { path: { org, id } } }),
      ),
    { success: "Route deleted", invalidates: [[...keys.org(org), "alert-routes"]], inline: true },
  );
  const channelName = new Map(channels.map((c) => [c.id, c.name]));
  const policyName = new Map(policies.map((p) => [p.id, p.name]));
  const targetOf = (route: Route) =>
    route.policyId
      ? `Escalation: ${policyName.get(route.policyId) ?? "deleted policy"}`
      : ((route.channelId && channelName.get(route.channelId)) ?? "Deleted channel");
  const scopeOf = (route: Route) =>
    route.checkId
      ? `Check: ${checks.data?.find((c) => c.id === route.checkId)?.name ?? "a check"}`
      : route.tags.length
        ? `Tagged ${route.tags.join(", ")}${route.projectId ? "" : ", in any project"}`
        : route.projectId
          ? "Every check"
          : "Every project's checks";
  const whenOf = (route: Route) =>
    route.events.map(statusLabel).join(", ") +
    (route.remindMinutes ? `; reminds every ${route.remindMinutes} min` : "");
  return (
    <>
      <SettingsCard
        id={inherited ? "inherited-routes" : project ? "project-routes" : "routes"}
        title={title}
        description={description}
        hint={hint}
        headerActions={
          editable && (
            <Button
              variant="outline"
              size="sm"
              disabled={channels.length === 0 && policies.length === 0}
              onClick={() => setDialog({ open: true })}
            >
              <Plus /> Add route
            </Button>
          )
        }
        list={
          <DataTable
            bare
            label={title}
            rows={routes}
            rowKey={(r) => r.id}
            empty={
              empty ?? (
                <EmptyState
                  variant="inline"
                  title="No routes."
                  description={channels.length ? "Add one to send incidents to a channel." : "Add a channel first."}
                />
              )
            }
            columns={[
              {
                id: "target",
                header: "Sends to",
                cell: (route) => (
                  <span className="flex min-w-0 flex-wrap items-center gap-2">
                    <span className="font-medium">{targetOf(route)}</span>
                    {route.key && <DeployBadge deployKey={route.key} />}
                  </span>
                ),
              },
              {
                id: "for",
                header: "For",
                grow: true,
                cell: (route) => <span className="truncate">{scopeOf(route)}</span>,
              },
              {
                id: "when",
                header: "When",
                hideBelow: "sm",
                cell: (route) => <span className="text-muted-foreground">{whenOf(route)}</span>,
              },
              ...(editable
                ? [
                    {
                      id: "actions",
                      header: <span className="sr-only">Actions</span>,
                      cell: (route: Route) => (
                        <div className="flex justify-end gap-1">
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-label={`Edit the route to ${targetOf(route)}`}
                            onClick={() => setDialog({ open: true, item: route })}
                          >
                            <Pencil />
                          </Button>
                          <ConfirmDialog
                            title="Delete this route?"
                            description={
                              route.key
                                ? `${targetOf(route)} stops hearing about ${scopeOf(route).toLowerCase()} until the next deploy, which declares it as ${route.key} and adds it back.`
                                : `${targetOf(route)} stops hearing about ${scopeOf(route).toLowerCase()}.`
                            }
                            action="Delete route"
                            onConfirm={() => remove.mutateAsync(route.id)}
                          >
                            <Button
                              variant="ghost"
                              size="icon-sm"
                              aria-label={`Delete the route to ${targetOf(route)}`}
                            >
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
        }
      />
      {editable && (
        <RouteDialog
          key={dialog.item?.id ?? "new"}
          org={org}
          channels={channels}
          policies={policies}
          route={dialog.item}
          project={owner}
          open={dialog.open}
          onOpenChange={(open) => setDialog((current) => ({ ...current, open }))}
        />
      )}
    </>
  );
}
