import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Bookmark, Check, ChevronDown, Columns3, Link2, Pencil, Save, Star, Trash2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, savedViewsQuery } from "#/api/queries";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { useAction } from "#/hooks/use-action";
import { NOT_VIEWED } from "#/lib/search";

type View = Schemas["SavedView"];
type List = Schemas["ViewList"];
type State = Record<string, unknown>;

/** A list's state as a view keeps it: its address without what is not the view's, and nothing unset. */
export function viewState(search: object): State {
  return Object.fromEntries(
    Object.entries(search).filter(
      ([key, value]) =>
        value !== undefined &&
        !(NOT_VIEWED as readonly string[]).includes(key) &&
        !(Array.isArray(value) && value.length === 0),
    ),
  );
}

/** A patch that replaces `search` with `next` whole, for a list whose setter merges. */
export function replacing(search: object, next: State): State {
  return { ...Object.fromEntries(Object.keys(search).map((key) => [key, undefined])), ...next };
}

/** The columns a reader may hide: every one named in words but the one that names the row. */
export function hideable<T extends { id: string; header: unknown; grow?: boolean }>(
  columns: T[],
): { id: string; label: string }[] {
  return columns.flatMap((column) =>
    typeof column.header === "string" && !column.grow ? [{ id: column.id, label: column.header }] : [],
  );
}

function same(a: State, b: State): boolean {
  const sorted = (state: State) =>
    JSON.stringify(Object.fromEntries(Object.entries(state).sort(([x], [y]) => x.localeCompare(y))));
  return sorted(a) === sorted(b);
}

/**
 * A list's saved views and its columns, at the end of its filter bar: open
 * a view, save the list as it is set up now, update, share or delete a
 * view, and pick the one the list opens on. A link to a view opens it, and
 * the list opens on the reader's default when its address names nothing.
 */
export function SavedViews<S extends object & { view?: string; cols?: string[] }>({
  org,
  project,
  list,
  search,
  blank,
  onApply,
  columns,
}: {
  org: string;
  project: string | null;
  list: List;
  search: S;
  /** The list's address when nothing is set. */
  blank: S;
  /** Replaces the list's whole address. */
  onApply: (next: State) => void;
  /** The columns a reader may hide, by id and name. */
  columns: { id: string; label: string }[];
}) {
  const queryClient = useQueryClient();
  const views = useQuery(savedViewsQuery(org, project, list));
  const [saving, setSaving] = useState<"new" | "edit" | null>(null);
  const applied = useRef(false);
  const current = views.data?.find((view) => view.id === search.view);
  const state = viewState(search);
  const pristine = same(state, viewState(blank));

  // A link to a view, or the reader's default when the address names
  // nothing: applied once, as the list opens.
  useEffect(() => {
    if (applied.current || !views.data) return;
    applied.current = true;
    const named = views.data.find((view) => view.id === search.view);
    const opening = named ?? (search.view ? undefined : views.data.find((view) => view.isDefault));
    if (opening && pristine) onApply({ ...(opening.state as State), view: opening.id });
  }, [views.data, search.view, pristine, onApply]);

  const invalidate = () => queryClient.invalidateQueries({ queryKey: [...keys.org(org), "views"] });
  const open = (view: View) => onApply({ ...(view.state as State), view: view.id });
  const update = useAction(
    (view: View) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/views/{id}", {
          params: { path: { org, id: view.id } },
          body: { state },
        }),
      ),
    { success: (view) => `${view.name} now shows this`, onSuccess: () => void invalidate() },
  );
  const toggleDefault = useAction(
    (view: View) =>
      view.isDefault
        ? unwrap(api.DELETE("/api/v1/orgs/{org}/views/{id}/default", { params: { path: { org, id: view.id } } }))
        : unwrap(api.PUT("/api/v1/orgs/{org}/views/{id}/default", { params: { path: { org, id: view.id } } })),
    {
      success: (_, view) => (view.isDefault ? "The list opens as it is set up" : `The list opens on ${view.name}`),
      onSuccess: () => void invalidate(),
    },
  );
  const remove = useAction(
    (view: View) => unwrap(api.DELETE("/api/v1/orgs/{org}/views/{id}", { params: { path: { org, id: view.id } } })),
    {
      success: (_, view) => `${view.name} deleted`,
      onSuccess: () => {
        void invalidate();
        onApply({ ...state, view: undefined });
      },
    },
  );
  const mine = (views.data ?? []).filter((view) => view.mine);
  const shared = (views.data ?? []).filter((view) => !view.mine);
  const changed = current && !same(state, viewState(current.state as State));
  const hidden = search.cols ?? [];
  const item = (view: View) => (
    <DropdownMenuItem key={view.id} onSelect={() => open(view)}>
      {view.id === current?.id ? <Check /> : <Bookmark className="text-muted-foreground" />}
      <span className="min-w-0 flex-1 truncate">{view.name}</span>
      {view.isDefault && <Star aria-label="Opens by default" className="size-3.5 fill-current text-muted-foreground" />}
    </DropdownMenuItem>
  );
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" className="max-w-56">
            <Bookmark />
            <span className="truncate">{current ? `${current.name}${changed ? " (edited)" : ""}` : "Views"}</span>
            <ChevronDown className="text-muted-foreground" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-64">
          {mine.length > 0 && (
            <>
              <DropdownMenuLabel>Your views</DropdownMenuLabel>
              {mine.map(item)}
            </>
          )}
          {shared.length > 0 && (
            <>
              <DropdownMenuLabel>Shared with the project</DropdownMenuLabel>
              {shared.map(item)}
            </>
          )}
          {(mine.length > 0 || shared.length > 0) && <DropdownMenuSeparator />}
          <DropdownMenuItem onSelect={() => setSaving("new")}>
            <Save /> Save as a new view…
          </DropdownMenuItem>
          {current && (
            <>
              {changed && current.can.includes("edit") && (
                <DropdownMenuItem onSelect={() => update.mutate(current)}>
                  <Save /> Update {current.name}
                </DropdownMenuItem>
              )}
              {current.can.includes("edit") && (
                <DropdownMenuItem onSelect={() => setSaving("edit")}>
                  <Pencil /> Rename or share…
                </DropdownMenuItem>
              )}
              <DropdownMenuItem onSelect={() => toggleDefault.mutate(current)}>
                <Star /> {current.isDefault ? "Stop opening on it" : "Open the list on it"}
              </DropdownMenuItem>
              <DropdownMenuItem
                onSelect={() => {
                  const url = new URL(window.location.href);
                  url.search = new URLSearchParams({ view: current.id }).toString();
                  void navigator.clipboard.writeText(url.href).then(() => toast.success("Link to the view copied"));
                }}
              >
                <Link2 /> Copy link
              </DropdownMenuItem>
              {current.can.includes("delete") && (
                <DropdownMenuItem variant="destructive" onSelect={() => remove.mutate(current)}>
                  <Trash2 /> Delete view
                </DropdownMenuItem>
              )}
            </>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" aria-label="Columns">
            <Columns3 />
            <span className="hidden lg:inline">Columns</span>
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuLabel>Columns shown</DropdownMenuLabel>
          {columns.map((column) => (
            <DropdownMenuCheckboxItem
              key={column.id}
              checked={!hidden.includes(column.id)}
              onSelect={(event) => event.preventDefault()}
              onCheckedChange={(shown) => {
                const next = shown ? hidden.filter((id) => id !== column.id) : [...hidden, column.id];
                onApply({ ...state, view: search.view, cols: next.length ? next : undefined });
              }}
            >
              {column.label}
            </DropdownMenuCheckboxItem>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
      {saving && (
        <ViewDialog
          org={org}
          project={project}
          list={list}
          state={state}
          view={saving === "edit" ? current : undefined}
          onClose={() => setSaving(null)}
          onSaved={(view) => {
            void invalidate();
            onApply({ ...(view.state as State), view: view.id });
          }}
        />
      )}
    </>
  );
}

/** Save the list as a new view, or rename and share the one open. */
function ViewDialog({
  org,
  project,
  list,
  state,
  view,
  onClose,
  onSaved,
}: {
  org: string;
  project: string | null;
  list: List;
  state: State;
  view?: View;
  onClose: () => void;
  onSaved: (view: View) => void;
}) {
  const [name, setName] = useState(view?.name ?? "");
  const [shared, setShared] = useState(view?.shared ?? false);
  const [opening, setOpening] = useState(view?.isDefault ?? false);
  return (
    <FormDialog
      open
      onOpenChange={(open) => !open && onClose()}
      title={view ? `Change ${view.name}` : "Save view"}
      description={
        view
          ? "Its filters stay as they are; Update in the Views menu saves the list as it is set up now."
          : "The list's filters, sort and columns as they are now, under a name."
      }
      submitLabel={view ? "Save view" : "Save view"}
      errorTitle="View not saved"
      submitDisabled={!name.trim()}
      onSubmit={async () => {
        const saved = view
          ? await unwrap(
              api.PATCH("/api/v1/orgs/{org}/views/{id}", {
                params: { path: { org, id: view.id } },
                body: { name: name.trim(), shared },
              }),
            )
          : await unwrap(
              api.POST("/api/v1/orgs/{org}/views", {
                params: { path: { org } },
                body: { list, project, name: name.trim(), shared, state, default: opening },
              }),
            );
        onSaved(saved);
      }}
    >
      <Field>
        <FieldLabel htmlFor="view-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="view-name"
              placeholder="Failing in production"
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
              value={name}
              onChange={(event) => setName(event.target.value)}
            />
          )}
        </DialogField>
      </Field>
      {project && (
        <Field orientation="horizontal" className="justify-between">
          <div className="flex flex-col gap-1">
            <FieldLabel htmlFor="view-shared">Share with the project</FieldLabel>
            <FieldDescription>Everyone in the project sees it in their Views menu.</FieldDescription>
          </div>
          <Switch id="view-shared" checked={shared} onCheckedChange={setShared} />
        </Field>
      )}
      {!view && (
        <Field orientation="horizontal" className="justify-between">
          <div className="flex flex-col gap-1">
            <FieldLabel htmlFor="view-default">Open the list on it</FieldLabel>
            <FieldDescription>Your list opens on this view when its address names none.</FieldDescription>
          </div>
          <Switch id="view-default" checked={opening} onCheckedChange={setOpening} />
        </Field>
      )}
    </FormDialog>
  );
}
