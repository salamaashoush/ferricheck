import { Link } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";
import { Pencil, Plus, Route as RouteIcon, Trash2 } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  channelsQuery,
  checksQuery,
  escalationPoliciesQuery,
  keys,
  orgQuery,
  projectsQuery,
  reachableChecksQuery,
  routesQuery,
} from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { retireServerError, useAppForm } from "#/components/app/form";
import { DeployBadge, ManagedByDeploy } from "#/components/app/managed-by-deploy";
import { Section } from "#/components/app/page";
import {
  ProjectFilter,
  facetOf,
  projectColumn,
  projectFacet,
  useProjectNames,
  useProjectsWhere,
} from "#/components/app/scope";
import { statusLabel } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Route = Schemas["Route"];

type RouteValues = { owner: string; target: string; scope: string; tags: string; events: string[]; remind: string };

/** A route made at organization level covers every project (the organization's) or one project's checks. */
const EVERY_PROJECT = "";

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
 * Adds or edits a route. A project's covers its checks: every one, those
 * with some tags, or one of them. The organization's covers every
 * project's checks or those with some tags. Editing keeps the route's
 * owner; adding one at organization level (`owners`) asks whose it is.
 */
export function RouteDialog({
  org,
  channels,
  policies,
  route,
  project,
  owners,
  open,
  onOpenChange,
}: {
  org: string;
  channels: Schemas["Channel"][];
  policies: Schemas["EscalationPolicy"][];
  route?: Route;
  /** The project whose route this is; absent for the organization's or a choice of `owners`. */
  project?: Schemas["Project"];
  /** Whose a new route may be: the organization's, and the projects where the caller manages alerting. */
  owners?: { organization: boolean; projects: Schemas["Project"][] };
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const firstOwner = owners && !owners.organization ? (owners.projects[0]?.slug ?? EVERY_PROJECT) : EVERY_PROJECT;
  const [owner, setOwner] = useState(project?.slug ?? firstOwner);
  const chosen = project ?? owners?.projects.find((p) => p.slug === owner);
  const checks = useQuery({ ...checksQuery(org, chosen?.slug ?? ""), enabled: open && Boolean(chosen) });
  const firstTarget = channels[0] ? `channel:${channels[0].id}` : policies[0] ? `policy:${policies[0].id}` : "";
  const form = useAppForm({
    defaultValues: {
      owner: project?.slug ?? firstOwner,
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
      if (chosen) {
        const path = { org, project: chosen.slug };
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
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setOwner(project?.slug ?? firstOwner);
      }}
      title={route ? "Edit route" : "Add an alert route"}
      description="Which checks' incidents go to a channel or an escalation policy, and when."
      submitLabel={route ? "Save route" : "Add route"}
      errorTitle={route ? "Route not saved" : "Route not added"}
      form={form}
      fieldOf={routeField}
    >
      <FieldGroup>
        {route?.key && <ManagedByDeploy deployKey={route.key} />}
        {owners && !route && (
          <form.Field name="owner">
            {(field) => (
              <Field>
                <FieldLabel>Covers</FieldLabel>
                <Select
                  value={field.state.value}
                  onValueChange={(value) => {
                    field.handleChange(value);
                    setOwner(value);
                    form.setFieldValue("scope", "all");
                  }}
                >
                  <SelectTrigger aria-label="Covers">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {owners.organization && <SelectItem value={EVERY_PROJECT}>Every project</SelectItem>}
                    {owners.projects.map((p) => (
                      <SelectItem key={p.id} value={p.slug}>
                        {p.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
                <FieldDescription>
                  A route for every project is the organization's; a project's covers only its checks.
                </FieldDescription>
              </Field>
            )}
          </form.Field>
        )}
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
                    {chosen ? `Every check in ${chosen.name}` : "Every project's checks"}
                  </SelectItem>
                  <SelectItem value="tags">
                    {chosen ? "Its checks with a tag" : "Checks with a tag, in any project"}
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

export const routesSearch = z.object({ create: z.boolean().optional(), project: projectFacet });
export type RoutesSearch = z.infer<typeof routesSearch>;

/** Where a route sends, by name. */
function useTargets(org: string) {
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const { data: policies } = useSuspenseQuery(escalationPoliciesQuery(org));
  const channelName = new Map(channels.map((c) => [c.id, c.name]));
  const policyName = new Map(policies.map((p) => [p.id, p.name]));
  return {
    channels,
    policies,
    targetOf: (route: Route) =>
      route.policyId
        ? `Escalation: ${policyName.get(route.policyId) ?? "deleted policy"}`
        : ((route.channelId && channelName.get(route.channelId)) ?? "Deleted channel"),
  };
}

const whenOf = (route: Route) =>
  route.events.map(statusLabel).join(", ") + (route.remindMinutes ? `; reminds every ${route.remindMinutes} min` : "");

/**
 * A table of routes: where each sends, for which checks and when. With
 * `projectColumn` each names its project ("Every project" for the
 * organization's); `editable` says which rows may be edited and deleted.
 */
function RoutesTable({
  org,
  label,
  routes,
  loading,
  error,
  onRetry,
  empty,
  checkNames,
  withProject,
  editable,
  onEdit,
}: {
  org: string;
  label: string;
  routes: Route[] | undefined;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  empty: ReactNode;
  checkNames: Map<string, string>;
  withProject: boolean;
  editable: (route: Route) => boolean;
  onEdit: (route: Route) => void;
}) {
  const { targetOf } = useTargets(org);
  const names = useProjectNames(org);
  const remove = useAction(
    (route: Route) =>
      unwrap(
        route.projectSlug
          ? api.DELETE("/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", {
              params: { path: { org, project: route.projectSlug, id: route.id } },
            })
          : api.DELETE("/api/v1/orgs/{org}/alert-routes/{id}", { params: { path: { org, id: route.id } } }),
      ),
    { success: "Route deleted", invalidates: [[...keys.org(org), "alert-routes"]], inline: true },
  );
  const scopeOf = (route: Route) =>
    route.checkId
      ? `Check: ${checkNames.get(route.checkId) ?? "a check"}`
      : route.tags.length
        ? `Tagged ${route.tags.join(", ")}${route.projectId ? "" : ", in any project"}`
        : route.projectId
          ? "Every check"
          : "Every project's checks";
  const anyEditable = (routes ?? []).some(editable);
  const columns: Column<Route>[] = [
    {
      id: "target",
      header: "Sends to",
      width: "w-64 max-w-64",
      cell: (route) => (
        <span className="flex min-w-0 items-center gap-2">
          <Truncate className="font-medium">{targetOf(route)}</Truncate>
          {route.key && <DeployBadge deployKey={route.key} />}
        </span>
      ),
    },
    { id: "for", header: "For", grow: true, cell: (route) => <Truncate>{scopeOf(route)}</Truncate> },
    ...(withProject
      ? [
          projectColumn<Route>(org, names, (route) => route.projectSlug, {
            empty: <span className="text-muted-foreground">Every project</span>,
          }),
        ]
      : []),
    {
      id: "when",
      header: "When",
      hideBelow: "lg",
      cell: (route) => <Truncate className="text-muted-foreground">{whenOf(route)}</Truncate>,
    },
    ...(anyEditable
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-20",
            cell: (route: Route) =>
              editable(route) && (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Edit the route to ${targetOf(route)}`}
                    onClick={() => onEdit(route)}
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
                    onConfirm={() => remove.mutateAsync(route)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Delete the route to ${targetOf(route)}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                </div>
              ),
          },
        ]
      : []),
  ];
  return (
    <DataTable
      label={label}
      rows={routes}
      loading={loading}
      error={error}
      onRetry={onRetry}
      rowKey={(r) => r.id}
      empty={empty}
      columns={columns}
    />
  );
}

/**
 * The Routes tab of Alerts. At organization level, the organization's own
 * routes and every reached project's, with a Project column and facet.
 * Inside a project, its own routes, then the organization's it inherits,
 * read-only, in a table of their own.
 */
export function RoutesPanel({
  org,
  project: slug,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  search: RoutesSearch;
  onSearch: (patch: Partial<RoutesSearch>) => void;
}) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { channels, policies } = useTargets(org);
  const project = slug ? projects.find((p) => p.slug === slug) : undefined;
  const facet = facetOf(slug, search.project);
  const routes = useQuery(routesQuery(org, slug, facet));
  const projectChecks = useQuery({ ...checksQuery(org, slug ?? ""), enabled: Boolean(slug) });
  const orgChecks = useQuery({ ...reachableChecksQuery(org), enabled: !slug });
  const checkNames = new Map((slug ? projectChecks.data : orgChecks.data)?.map((c) => [c.id, c.name]) ?? []);
  const [creating, setCreating] = useCreateDialog();
  const [editing, setEditing] = useState<{ open: boolean; item?: Route }>({ open: false });
  const editable = (route: Route) =>
    route.projectSlug ? can.project(route.projectSlug, "alerts.edit") : can.org("alerts.edit");
  const managed = useProjectsWhere(org, "alerts.edit");
  const owners = {
    organization: slug === null && can.org("alerts.edit"),
    projects: slug ? managed.filter((p) => p.slug === slug) : managed,
  };
  const mayAdd = owners.organization || owners.projects.length > 0;
  const noTarget = channels.length === 0 && policies.length === 0;
  const own = slug ? routes.data?.filter((route) => route.projectId) : routes.data;
  const inherited = slug ? routes.data?.filter((route) => !route.projectId) : undefined;
  const add = mayAdd && !noTarget && (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> Add route
    </Button>
  );
  const addChannel = can.org("channels.edit") && (
    <Button asChild size="sm">
      <Link to="/$org/alerts/channels" params={{ org }} search={{ create: true }}>
        <Plus /> Add channel
      </Link>
    </Button>
  );
  const alerts = (
    <Link to="/$org/alerts" params={{ org }} className="text-link hover:underline">
      {organization.name}'s Alerts
    </Link>
  );
  const editingOwner = editing.item?.projectSlug
    ? projects.find((p) => p.slug === editing.item?.projectSlug)
    : undefined;
  return (
    <>
      <PanelToolbar
        description={
          slug
            ? `Which of ${project?.name ?? "the project"}'s incidents go to a channel or an escalation policy, and when.`
            : "Which incidents go to a channel or an escalation policy, and when: the organization's routes cover every project, a project's only its checks."
        }
      >
        {!slug && <ProjectFilter org={org} value={facet} onChange={(value) => onSearch({ project: value })} />}
        {(own?.length ?? 0) > 0 && add}
      </PanelToolbar>
      <RoutesTable
        org={org}
        label={slug ? `${project?.name ?? "The project"}'s routes` : "Routes"}
        routes={own}
        loading={routes.isPending}
        error={routes.error}
        onRetry={() => void routes.refetch()}
        checkNames={checkNames}
        withProject={!slug}
        editable={editable}
        onEdit={(route) => setEditing({ open: true, item: route })}
        empty={
          facet.length > 0 ? (
            <EmptyState
              title="No routes in these projects."
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({ project: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={RouteIcon}
              title={slug ? "No routes of its own" : "No alert routes yet"}
              description={
                noTarget
                  ? "A route sends a check's incidents to a channel. Add a channel first, then route incidents to it."
                  : slug
                    ? "A route sends some of the project's incidents to a channel or an escalation policy; until it has one, its incidents go only where the organization's routes send them."
                    : "A route sends incidents to a channel or an escalation policy. Until one exists, incidents open and nobody is told."
              }
              action={noTarget ? addChannel : add}
            />
          )
        }
      />
      {slug && (
        <Section
          id="inherited-routes"
          title={`From ${organization.name}`}
          description={
            <>
              The organization's routes cover every project's checks, this one's too. Read-only here. Change them in{" "}
              {alerts}.
            </>
          }
        >
          <RoutesTable
            org={org}
            label={`From ${organization.name}`}
            routes={inherited}
            loading={routes.isPending}
            checkNames={checkNames}
            withProject={false}
            editable={() => false}
            onEdit={() => undefined}
            empty={<EmptyState variant="inline" title="None." description="No route covers every project." />}
          />
        </Section>
      )}
      {mayAdd && (
        <RouteDialog
          org={org}
          channels={channels}
          policies={policies}
          project={slug ? project : undefined}
          owners={slug ? undefined : owners}
          open={creating}
          onOpenChange={setCreating}
        />
      )}
      {editing.item && (
        <RouteDialog
          key={editing.item.id}
          org={org}
          channels={channels}
          policies={policies}
          route={editing.item}
          project={editingOwner}
          open={editing.open}
          onOpenChange={(open) => setEditing((current) => ({ ...current, open }))}
        />
      )}
    </>
  );
}
