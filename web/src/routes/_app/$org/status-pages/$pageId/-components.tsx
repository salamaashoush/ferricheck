import { Link } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ArrowDown, ArrowUp, LayoutList, Pencil, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery, reachableChecksQuery, statusComponentsQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { retireServerError, useAppForm } from "#/components/app/form";
import { KindIcon } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { SearchField } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { FieldSet, FieldLegend, FieldDescription } from "#/components/ui/field";
import { ScrollArea } from "#/components/ui/scroll-area";

type Component = Schemas["StatusComponent"];

type Values = { name: string; description: string; groupName: string; checkIds: string[] };

/** Adds or changes one component: its name, group, description and the checks it follows. */
function ComponentDialog({
  org,
  page,
  component,
  groups,
  open,
  onOpenChange,
}: {
  org: string;
  page: string;
  component?: Component;
  groups: string[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const { data: checks } = useSuspenseQuery(reachableChecksQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [search, setSearch] = useState("");
  const projectName = new Map(projects.map((p) => [p.slug, p.name]));
  const form = useAppForm({
    defaultValues: {
      name: component?.name ?? "",
      description: component?.description ?? "",
      groupName: component?.groupName ?? "",
      checkIds: component?.checks.map((check) => check.id) ?? [],
    } as Values,
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      const body = { ...value, name: value.name.trim(), groupName: value.groupName.trim() };
      if (component) {
        await unwrap(
          api.PUT("/api/v1/orgs/{org}/status-pages/{id}/components/{component}", {
            params: { path: { org, id: page, component: component.id } },
            body,
          }),
        );
      } else {
        await unwrap(
          api.POST("/api/v1/orgs/{org}/status-pages/{id}/components", { params: { path: { org, id: page } }, body }),
        );
      }
      await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
    },
  });
  const needle = search.trim().toLowerCase();
  const shown = checks.filter(
    (check) =>
      !needle ||
      check.name.toLowerCase().includes(needle) ||
      (projectName.get(check.projectSlug) ?? check.projectSlug).toLowerCase().includes(needle),
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setSearch("");
      }}
      title={component ? `Edit ${component.name}` : "Add a component"}
      description="A part of your service as your users know it, following the checks that watch it."
      submitLabel={component ? "Save component" : "Add component"}
      errorTitle={component ? "Component not saved" : "Component not added"}
      form={form}
    >
      <form.AppField
        name="name"
        validators={{ onSubmit: ({ value }) => (value.trim() ? undefined : "Name the component.") }}
      >
        {(field) => <field.TextField label="Name" placeholder="Card payments" autoComplete="off" />}
      </form.AppField>
      <form.AppField name="groupName">
        {(field) => (
          <field.TextField
            label="Group"
            placeholder="Payments"
            autoComplete="off"
            list={`groups-${page}`}
            description="Optional. Components with the same group show together."
          />
        )}
      </form.AppField>
      <datalist id={`groups-${page}`}>
        {groups.map((group) => (
          <option key={group} value={group} />
        ))}
      </datalist>
      <form.AppField name="description">
        {(field) => (
          <field.TextareaField
            label="Description"
            placeholder="Paying by card in the shop and the app."
            description="Optional. Shown to your users beside its name."
          />
        )}
      </form.AppField>
      <form.Field name="checkIds">
        {(field) => (
          <FieldSet>
            <FieldLegend variant="label">Checks</FieldLegend>
            <FieldDescription>
              {component?.hiddenChecks
                ? `It also follows ${component.hiddenChecks} check${component.hiddenChecks === 1 ? "" : "s"} in projects you do not reach, which stay.`
                : "Optional. A component following no check changes only with status reports."}
            </FieldDescription>
            <SearchField value={search} onChange={setSearch} placeholder="Find a check" label="Find a check" />
            <ScrollArea className="h-48 rounded-md border">
              <div className="flex flex-col p-1">
                {shown.length === 0 && (
                  <p className="px-2 py-1.5 text-muted-foreground">
                    {checks.length === 0 ? "No checks yet." : `No checks match “${search}”.`}
                  </p>
                )}
                {shown.map((check) => (
                  <label
                    key={check.id}
                    className="flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 hover:bg-accent"
                  >
                    <Checkbox
                      checked={field.state.value.includes(check.id)}
                      onCheckedChange={(on) =>
                        field.handleChange(
                          on ? [...field.state.value, check.id] : field.state.value.filter((id) => id !== check.id),
                        )
                      }
                    />
                    <KindIcon kind={check.kind as CheckKind} className="shrink-0" />
                    <span className="min-w-0 flex-1 truncate">{check.name}</span>
                    <span className="truncate type-meta text-faint">
                      {projectName.get(check.projectSlug) ?? check.projectSlug}
                    </span>
                  </label>
                ))}
              </div>
            </ScrollArea>
          </FieldSet>
        )}
      </form.Field>
    </FormDialog>
  );
}

function ChecksCell({ org, component }: { org: string; component: Component }) {
  if (component.checks.length === 0 && component.hiddenChecks === 0) {
    return <span className="text-faint">No checks</span>;
  }
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-0.5">
      {component.checks.map((check) => (
        <span key={check.id} className="inline-flex min-w-0 items-center gap-1.5 text-muted-foreground">
          <KindIcon kind={check.kind as CheckKind} className="shrink-0" />
          <Link
            to="/$org/$project/checks/$checkId"
            params={{ org, project: check.projectSlug, checkId: check.id }}
            className="truncate hover:text-foreground hover:underline"
          >
            {check.name}
          </Link>
          {check.incidentId && check.incidentNumber && (
            <Link
              to="/$org/$project/incidents/$incidentId"
              params={{ org, project: check.projectSlug, incidentId: check.incidentId }}
              className="font-medium text-bad-foreground tabular-nums hover:underline"
            >
              INC-{check.incidentNumber}
            </Link>
          )}
        </span>
      ))}
      {component.hiddenChecks > 0 && <span className="text-faint">+{component.hiddenChecks} you do not reach</span>}
    </span>
  );
}

/** A page's components as a table: added and changed in a dialog, ordered from each row. */
export function Components({ org, page }: { org: string; page: string }) {
  const { data: components } = useSuspenseQuery(statusComponentsQuery(org, page));
  const edit = useRights(org).org("status_pages.edit");
  const [adding, setAdding] = useCreateDialog();
  const [editing, setEditing] = useState<Component>();
  const invalidates = [[...keys.org(org), "status-pages"]];
  const order = useAction(
    (ids: string[]) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/status-pages/{id}/components/order", {
          params: { path: { org, id: page } },
          body: ids,
        }),
      ),
    { invalidates },
  );
  const remove = useAction(
    (component: Component) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/status-pages/{id}/components/{component}", {
          params: { path: { org, id: page, component: component.id } },
        }),
      ),
    { success: (_, component) => `Removed ${component.name}`, invalidates },
  );
  const move = (index: number, by: number) => {
    const ids = components.map((component) => component.id);
    const [id] = ids.splice(index, 1);
    if (id) ids.splice(index + by, 0, id);
    order.mutate(ids);
  };
  const groups = [...new Set(components.map((component) => component.groupName).filter(Boolean))];
  const add = edit && (
    <Button onClick={() => setAdding(true)}>
      <Plus /> Add component
    </Button>
  );
  const columns: Column<Component>[] = [
    {
      id: "name",
      header: "Component",
      width: "w-56 max-w-56",
      cell: (component) => (
        <span className="flex min-w-0 flex-col">
          <Truncate className="font-medium">{component.name}</Truncate>
          {component.description && (
            <Truncate className="type-meta text-muted-foreground">{component.description}</Truncate>
          )}
        </span>
      ),
    },
    {
      id: "group",
      header: "Group",
      width: "w-36 max-w-36",
      hideBelow: "md",
      cell: (component) => <Truncate className="text-muted-foreground">{component.groupName}</Truncate>,
    },
    {
      id: "checks",
      header: "Checks",
      grow: true,
      cell: (component) => <ChecksCell org={org} component={component} />,
    },
    ...(edit
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-40",
            cell: (component: Component) => {
              const index = components.indexOf(component);
              return (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    disabled={index === 0 || order.isPending}
                    onClick={() => move(index, -1)}
                    aria-label={`Move ${component.name} up`}
                  >
                    <ArrowUp />
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    disabled={index === components.length - 1 || order.isPending}
                    onClick={() => move(index, 1)}
                    aria-label={`Move ${component.name} down`}
                  >
                    <ArrowDown />
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Edit ${component.name}`}
                    onClick={() => setEditing(component)}
                  >
                    <Pencil />
                  </Button>
                  <ConfirmDialog
                    title={`Remove ${component.name}?`}
                    description="It disappears from the page. Its checks and their history stay."
                    action="Remove component"
                    onConfirm={() => remove.mutateAsync(component)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Remove ${component.name}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                </div>
              );
            },
          } satisfies Column<Component>,
        ]
      : []),
  ];
  return (
    <>
      <PanelToolbar description="What your users see listed, each following the checks that watch it.">
        {components.length > 0 && add}
      </PanelToolbar>
      <DataTable
        label="Components"
        rows={components}
        rowKey={(component) => component.id}
        columns={columns}
        empty={
          <EmptyState
            icon={LayoutList}
            title="No components yet"
            description={
              edit
                ? "Add the parts of your service your users know, such as Website or Card payments."
                : "An owner or admin adds the parts of the service the page shows."
            }
            action={add}
          />
        }
      />
      {edit && (
        <>
          <ComponentDialog key="new" org={org} page={page} groups={groups} open={adding} onOpenChange={setAdding} />
          {editing && (
            <ComponentDialog
              key={editing.id}
              org={org}
              page={page}
              component={editing}
              groups={groups}
              open
              onOpenChange={(open) => !open && setEditing(undefined)}
            />
          )}
        </>
      )}
    </>
  );
}
