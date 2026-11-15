import { Link } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";
import { BellRing, MoreHorizontal, Pencil, Plus, Route as RouteIcon, Siren, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelsQuery, escalationPoliciesQuery, keys, orgQuery, projectsQuery, routesQuery } from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { DataTable, TableNote, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { retireServerError, useAppForm } from "#/components/app/form";
import { DeployBadge, ManagedByDeploy } from "#/components/app/managed-by-deploy";
import { Section } from "#/components/app/page";
import { ProjectFilter, projectColumn, useProjectNames, useProjectsWhere } from "#/components/app/scope";
import { statusLabel } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useCheckChoices } from "#/hooks/use-check-choices";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Input } from "#/components/ui/input";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { facetOf } from "#/lib/search";
import type { RoutesSearch } from "#/lib/search";

type Route = Schemas["Route"];

type RouteValues = {
  owner: string;
  target: string;
  scope: string;
  tags: string;
  severities: string[];
  events: string[];
};

const SEVERITIES = ["critical", "major", "minor"] as const;

/**
 * A route made at organization level covers every project (the
 * organization's) or one project's checks. Not a slug a project can take,
 * and not the empty string, which a select reads as no value.
 */
const EVERY_PROJECT = "~organization";

function tagList(value: string): string[] {
  return value
    .split(",")
    .map((tag) => tag.trim())
    .filter(Boolean);
}

/** Only the tags input shows its own error; the rest go to the form's alert. */
const routeField = (field: string) => (field === "tags" ? "tags" : undefined);

/**
 * Adds or edits a route. A project's covers its checks (every one, those
 * with some tags, or one of them) or its tunnels; the organization's
 * covers every project's checks or those with some tags, or its locations,
 * runners and tunnels; either narrows by severity. Editing keeps the
 * route's owner; adding one at organization level (`owners`) asks whose it
 * is. The fallback route changes only where it sends and when.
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
  const [checkSearch, setCheckSearch] = useState("");
  const checks = useCheckChoices({
    org,
    project: chosen?.slug ?? "",
    search: checkSearch,
    picked: route?.checkId ? [route.checkId] : [],
    enabled: open && Boolean(chosen),
  });
  const firstTarget = channels[0] ? `channel:${channels[0].id}` : policies[0] ? `policy:${policies[0].id}` : "";
  const form = useAppForm({
    defaultValues: {
      owner: project?.slug ?? firstOwner,
      target: route?.policyId
        ? `policy:${route.policyId}`
        : route?.channelId
          ? `channel:${route.channelId}`
          : route?.fallback
            ? "admins"
            : firstTarget,
      scope:
        route?.subject === "infrastructure"
          ? "infrastructure"
          : route?.checkId
            ? `check:${route.checkId}`
            : route?.tags.length
              ? "tags"
              : "all",
      tags: route?.tags.join(", ") ?? "",
      severities: route?.severities ?? [...SEVERITIES],
      events: route?.events ?? ["opened", "resolved"],
    } satisfies RouteValues as RouteValues,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      const infrastructure = value.scope === "infrastructure";
      const body = {
        subject: infrastructure ? "infrastructure" : "incidents",
        channelId: value.target.startsWith("channel:") ? value.target.slice(8) : null,
        policyId: value.target.startsWith("policy:") ? value.target.slice(7) : null,
        checkId: value.scope.startsWith("check:") ? value.scope.slice(6) : null,
        tags: value.scope === "tags" ? tagList(value.tags) : [],
        severities: value.severities,
        events: infrastructure ? value.events.filter((event) => event !== "acknowledged") : value.events,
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
      title={route?.fallback ? "Change the fallback route" : route ? "Edit route" : "Add an alert route"}
      description={
        route?.fallback
          ? "Where incidents go when no other route covers them."
          : "Which incidents go to a channel or an escalation policy, and when."
      }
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
              <form.Subscribe selector={(state) => state.values.scope}>
                {(scope) => (
                  <Select value={field.state.value} onValueChange={field.handleChange}>
                    <SelectTrigger aria-label="Send to">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {route?.fallback && <SelectItem value="admins">Owners and admins, by email</SelectItem>}
                      {channels.map((c) => (
                        <SelectItem key={c.id} value={`channel:${c.id}`}>
                          {c.name}
                        </SelectItem>
                      ))}
                      {scope !== "infrastructure" &&
                        policies.map((p) => (
                          <SelectItem key={p.id} value={`policy:${p.id}`}>
                            Escalation: {p.name}
                          </SelectItem>
                        ))}
                    </SelectContent>
                  </Select>
                )}
              </form.Subscribe>
              {route?.fallback && (
                <FieldDescription>Every incident no other route covers is announced here.</FieldDescription>
              )}
            </Field>
          )}
        </form.Field>
        {!route?.fallback && (
          <form.Field name="scope">
            {(field) => (
              <Field>
                <FieldLabel>For</FieldLabel>
                <Select
                  value={field.state.value}
                  onValueChange={(value) => {
                    field.handleChange(value);
                    if (value === "infrastructure" && form.getFieldValue("target").startsWith("policy:"))
                      form.setFieldValue("target", firstTarget.startsWith("channel:") ? firstTarget : "");
                  }}
                >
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
                    {checks.checks.map((c) => (
                      <SelectItem key={c.id} value={`check:${c.id}`}>
                        Check: {c.name}
                      </SelectItem>
                    ))}
                    <SelectItem value="infrastructure">
                      {chosen ? "Its tunnels' alerts" : "Locations, runners and tunnels"}
                    </SelectItem>
                  </SelectContent>
                </Select>
                {(checks.more || checkSearch) && (
                  <Input
                    aria-label="Find a check"
                    placeholder="Find a check by name or tag"
                    value={checkSearch}
                    onChange={(event) => setCheckSearch(event.target.value)}
                  />
                )}
              </Field>
            )}
          </form.Field>
        )}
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
        {!route?.fallback && (
          <form.Field
            name="severities"
            validators={{ onSubmit: ({ value }) => (value.length === 0 ? "Pick at least one severity." : undefined) }}
          >
            {(field) => (
              <FieldSet>
                <FieldLegend variant="label">Severities</FieldLegend>
                <div className="flex flex-wrap gap-4">
                  {SEVERITIES.map((severity) => (
                    <label key={severity} className="flex items-center gap-2">
                      <Checkbox
                        checked={field.state.value.includes(severity)}
                        onCheckedChange={(checked) =>
                          field.handleChange(
                            checked
                              ? SEVERITIES.filter((s) => s === severity || field.state.value.includes(s))
                              : field.state.value.filter((s) => s !== severity),
                          )
                        }
                      />
                      {statusLabel(severity)}
                    </label>
                  ))}
                </div>
                <Errors meta={field.state.meta} />
              </FieldSet>
            )}
          </form.Field>
        )}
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
      </FieldGroup>
    </FormDialog>
  );
}

/** Where a route sends, by name. */
const targetOf = (route: Route) => (route.policyId ? `Escalation: ${route.targetName}` : route.targetName);

const whenOf = (route: Route) => route.events.map(statusLabel).join(", ");

const sentence = (text: string) => text.charAt(0).toUpperCase() + text.slice(1);

function RouteMenu({ org, route, onEdit }: { org: string; route: Route; onEdit: (route: Route) => void }) {
  const [removing, setRemoving] = useState(false);
  const remove = useAction(
    () =>
      unwrap(
        route.projectSlug
          ? api.DELETE("/api/v1/orgs/{org}/projects/{project}/alert-routes/{id}", {
              params: { path: { org, project: route.projectSlug, id: route.id } },
            })
          : api.DELETE("/api/v1/orgs/{org}/alert-routes/{id}", { params: { path: { org, id: route.id } } }),
      ),
    { success: "Route deleted", invalidates: [[...keys.org(org), "alert-routes"]], inline: true },
  );
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Actions for the route to ${targetOf(route)}`}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem onSelect={() => onEdit(route)}>
            <Pencil /> Edit…
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
            <Trash2 /> Delete…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title="Delete this route?"
        description={
          route.key
            ? `${targetOf(route)} stops hearing about ${route.covers} until the next deploy, which declares it as ${route.key} and adds it back. Open incidents it paged still hear them end.`
            : `${targetOf(route)} stops hearing about ${route.covers}. Open incidents it paged still hear them end.`
        }
        action="Delete route"
        onConfirm={() => remove.mutateAsync(undefined)}
      />
    </>
  );
}

/**
 * A table of routes: what each covers, for which project, where it sends
 * and when. With `withProject` each names its project ("Every project" for
 * the organization's); `editable` says which rows may be edited.
 */
function RoutesTable({
  org,
  label,
  routes,
  loading,
  error,
  onRetry,
  empty,
  withProject,
  editable,
  onEdit,
  note,
}: {
  org: string;
  label: string;
  routes: Route[] | undefined;
  loading?: boolean;
  error?: { message: string } | null;
  onRetry?: () => void;
  empty: ReactNode;
  withProject: boolean;
  editable: (route: Route) => boolean;
  onEdit: (route: Route) => void;
  note?: ReactNode;
}) {
  const names = useProjectNames(org);
  const anyEditable = (routes ?? []).some(editable);
  const columns: Column<Route>[] = [
    {
      id: "covers",
      header: "For",
      grow: true,
      cell: (route) => (
        <span className="flex min-w-0 items-center gap-2">
          <Truncate className="font-medium">{sentence(route.covers)}</Truncate>
          {route.key && <DeployBadge deployKey={route.key} />}
        </span>
      ),
    },
    ...(withProject
      ? [
          projectColumn<Route>(org, names, (route) => route.projectSlug, {
            empty: <span className="text-muted-foreground">Every project</span>,
          }),
        ]
      : []),
    {
      id: "target",
      header: "Sends to",
      width: "w-64 max-w-64",
      cell: (route) => (
        <span className="flex min-w-0 items-center gap-2 text-muted-foreground">
          {route.policyId ? <Siren className="size-3.5 shrink-0" /> : <BellRing className="size-3.5 shrink-0" />}
          <Truncate>{route.targetName}</Truncate>
        </span>
      ),
    },
    {
      id: "when",
      header: "When",
      width: "w-56",
      hideBelow: "lg",
      cell: (route) => <Truncate className="text-muted-foreground">{whenOf(route)}</Truncate>,
    },
    ...(anyEditable
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-10",
            cell: (route: Route) => editable(route) && <RouteMenu org={org} route={route} onEdit={onEdit} />,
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
      footer={note}
    />
  );
}

/** Where incidents no route covers go, under the routes, with its Change. */
function FallbackNote({ route, onChange }: { route: Route | undefined; onChange?: () => void }) {
  if (!route) return null;
  return (
    <TableNote>
      <span className="flex flex-wrap items-center gap-x-2">
        <span>
          Incidents no route covers go to <span className="text-foreground">{route.targetName}</span>, the fallback.
        </span>
        {onChange && (
          <button type="button" className="text-link hover:underline" onClick={onChange}>
            Change
          </button>
        )}
      </span>
    </TableNote>
  );
}

/**
 * The Routes tab of Alerts. At organization level, the organization's own
 * routes and every reached project's, with a Project column and facet, the
 * fallback in a note under them. Inside a project, its own routes, then
 * the organization's it inherits, read-only, in a table of their own.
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
  const project = slug ? projects.find((p) => p.slug === slug) : undefined;
  const facet = facetOf(slug, search.project);
  const routes = useQuery(routesQuery(org, slug, facet));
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
  const channelList = useQuery({ ...channelsQuery(org), enabled: mayAdd });
  const policyList = useQuery({ ...escalationPoliciesQuery(org), enabled: mayAdd });
  const channels = channelList.data ?? [];
  const policies = policyList.data ?? [];
  const noTarget = channelList.isSuccess && policyList.isSuccess && channels.length === 0 && policies.length === 0;
  const fallback = routes.data?.find((route) => route.fallback);
  const listed = routes.data?.filter((route) => !route.fallback);
  const own = slug ? listed?.filter((route) => route.projectId) : listed;
  const inherited = slug ? listed?.filter((route) => !route.projectId) : undefined;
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
  const changeFallback =
    fallback && slug === null && can.org("alerts.edit") ? () => setEditing({ open: true, item: fallback }) : undefined;
  return (
    <>
      <PanelToolbar
        description={
          slug
            ? `Where ${project?.name ?? "the project"}'s incidents and tunnel alerts go. Every route that covers one sends.`
            : "Where incidents and alerts about locations, runners and tunnels go. Every route that covers one sends."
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
        withProject={!slug}
        editable={editable}
        onEdit={(route) => setEditing({ open: true, item: route })}
        note={!slug && <FallbackNote route={fallback} onChange={changeFallback} />}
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
                  ? "A route sends incidents to a channel. Add a channel first, then route incidents to it."
                  : slug
                    ? "A route sends some of the project's incidents to a channel or an escalation policy; until it has one, its incidents go where the organization's routes send them."
                    : "A route sends incidents to a channel or an escalation policy. Until one exists, every incident goes to the fallback."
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
            withProject={false}
            editable={() => false}
            onEdit={() => undefined}
            note={<FallbackNote route={fallback} />}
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
