import { createFileRoute, Link, useNavigate } from "@tanstack/react-router";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { FileJson, Plus, Trash2, Upload } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { browserFilesQuery, keys, projectsQuery } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { DataTable, Truncate } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { size } from "#/components/app/run/common";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { SegmentedControl } from "#/components/app/toolbar";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";
import { count } from "#/lib/format";

type BrowserFile = Schemas["BrowserFile"];
type Kind = Schemas["BrowserFileKind"];

export const Route = createFileRoute("/_app/$org/settings/browser-files")({
  validateSearch: z.object({ project: z.string().optional() }),
  loaderDeps: ({ search }) => ({ project: search.project }),
  loader: async ({ context, params, deps }) => {
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    const project = projects.find((p) => p.slug === deps.project) ?? projects[0];
    if (project) await context.queryClient.ensureQueryData(browserFilesQuery(params.org, project.slug));
  },
  staticData: { crumb: "Browser files" },
  head: () => ({ meta: [{ title: "Browser files · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: BrowserFiles,
});

const KINDS: Record<Kind, { label: string; placeholder: string; hint: string }> = {
  storage_state: {
    label: "Storage state",
    placeholder: '{ "cookies": [ ... ], "origins": [ ... ] }',
    hint: "What context.storageState() writes after a sign-in: cookies and each origin's local storage. A check that names it starts signed in.",
  },
  har: {
    label: "HAR archive",
    placeholder: '{ "log": { "entries": [ ... ] } }',
    hint: "A HAR 1.2 archive, as a browser's network panel or a check's own HAR evidence saves it. A check that names it answers requests from it.",
  },
};

/** What a file says about itself, in a few words. */
function holds(file: BrowserFile): string {
  const { cookies = 0, origins = 0, entries = 0, hosts = [] } = file.summary;
  const what =
    file.kind === "har"
      ? `${count(entries)} ${entries === 1 ? "response" : "responses"}`
      : `${count(cookies)} ${cookies === 1 ? "cookie" : "cookies"}, ${count(origins)} ${origins === 1 ? "origin" : "origins"}`;
  return hosts.length > 0 ? `${what} for ${hosts.slice(0, 3).join(", ")}${hosts.length > 3 ? " and more" : ""}` : what;
}

/** Pasted JSON, or the text of a file chosen from disk. */
function JsonInput({
  id,
  value,
  onChange,
  placeholder,
  label,
}: {
  id: string;
  value: string;
  onChange: (text: string) => void;
  placeholder: string;
  label: string;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const [chosen, setChosen] = useState<string>();
  return (
    <div className="flex flex-col gap-2">
      <DialogField name="content">
        {(error) => (
          <Textarea
            id={id}
            rows={6}
            spellCheck={false}
            placeholder={placeholder}
            className="max-h-64 font-mono text-xs"
            value={value}
            onChange={(event) => {
              setChosen(undefined);
              onChange(event.target.value);
            }}
            aria-invalid={Boolean(error) || undefined}
          />
        )}
      </DialogField>
      <div className="flex items-center gap-3">
        <input
          ref={picker}
          type="file"
          accept=".json,.har,application/json"
          className="sr-only"
          tabIndex={-1}
          aria-label={label}
          onChange={async (event) => {
            const file = event.target.files?.[0];
            if (!file) return;
            onChange(await file.text());
            setChosen(`${file.name}, ${size(file.size)}`);
            event.target.value = "";
          }}
        />
        <Button type="button" variant="outline" size="sm" onClick={() => picker.current?.click()}>
          <Upload /> Choose a file
        </Button>
        <span className="type-meta text-faint">{chosen ?? "Or paste the JSON above."}</span>
      </div>
    </div>
  );
}

function AddFileDialog({
  org,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [kind, setKind] = useState<Kind>("storage_state");
  const [name, setName] = useState("");
  const [content, setContent] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/browser-files", {
          params: { path: { org, project } },
          body: { kind, name: name.trim(), content },
        }),
      ),
    { success: (file) => `${file.name} saved`, invalidates: [[...keys.org(org), "browser-files"]], inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setContent("");
        }
      }}
      size="lg"
      title="Add a file"
      description="Checks of the project refer to it by name, under Starting state."
      submitLabel="Add file"
      errorTitle="File not added"
      submitDisabled={!name.trim() || !content.trim()}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel>Kind</FieldLabel>
        <SegmentedControl
          label="Kind"
          size="sm"
          value={kind}
          onChange={setKind}
          items={[
            { value: "storage_state", label: KINDS.storage_state.label },
            { value: "har", label: KINDS.har.label },
          ]}
        />
        <FieldDescription>{KINDS[kind].hint}</FieldDescription>
      </Field>
      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel htmlFor="file-name">Name</FieldLabel>
          <DialogField name="name" description="Letters, digits, dots, dashes and underscores.">
            {(error) => (
              <Input
                id="file-name"
                placeholder={kind === "har" ? "checkout.har" : "signed-in"}
                value={name}
                onChange={(e) => setName(e.target.value.replace(/[^A-Za-z0-9._-]/g, "-"))}
                className="font-mono"
                autoComplete="off"
                aria-invalid={Boolean(error) || undefined}
              />
            )}
          </DialogField>
        </Field>
      </div>
      <Field>
        <FieldLabel htmlFor="file-content">Content</FieldLabel>
        <JsonInput
          id="file-content"
          label="File to upload"
          value={content}
          onChange={setContent}
          placeholder={KINDS[kind].placeholder}
        />
      </Field>
    </FormDialog>
  );
}

function ReplaceFileDialog({
  org,
  project,
  file,
  onOpenChange,
}: {
  org: string;
  project: string;
  file: BrowserFile | undefined;
  onOpenChange: (open: boolean) => void;
}) {
  const [replacement, setReplacement] = useState("");
  const update = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/browser-files/{id}", {
          params: { path: { org, project, id: file?.id ?? "" } },
          body: { content: replacement },
        }),
      ),
    { success: (saved) => `${saved.name} replaced`, invalidates: [[...keys.org(org), "browser-files"]], inline: true },
  );
  return (
    <FormDialog
      open={file !== undefined}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setReplacement("");
      }}
      size="lg"
      title={`Replace ${file?.name ?? "file"}`}
      description="Checks that use it read the new content from their next run. The old content is not kept."
      submitLabel="Replace file"
      errorTitle="File not replaced"
      submitDisabled={!replacement.trim()}
      onSubmit={() => update.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="replace-content">New content</FieldLabel>
        <JsonInput
          id="replace-content"
          label="Replacement file to upload"
          value={replacement}
          onChange={setReplacement}
          placeholder={file ? KINDS[file.kind].placeholder : ""}
        />
      </Field>
    </FormDialog>
  );
}

function BrowserFiles() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const selected = projects.find((p) => p.slug === search.project) ?? projects[0];
  const project = selected?.slug ?? "";
  const files = useQuery({ ...browserFilesQuery(org, project), enabled: Boolean(project) }).data ?? [];
  const [adding, setAdding] = useState(false);
  const [replacing, setReplacing] = useState<BrowserFile>();
  const editable = selected?.can.includes("values.edit") ?? false;
  const remove = useAction(
    (id: string) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/browser-files/{id}", {
          params: { path: { org, project, id } },
        }),
      ),
    { success: "File deleted", invalidates: [[...keys.org(org), "browser-files"]], inline: true },
  );

  return (
    <>
      <PageHeader
        title="Browser files"
        description="Files a project's browser checks start from: a storage state, so a page starts signed in, and HAR archives to answer requests from. They are encrypted at rest like secrets, never shown again, and reach a runner only inside the job of a check that names them."
        actions={
          projects.length > 1 && (
            <Select
              value={project}
              onValueChange={(next) => void navigate({ search: { project: next }, replace: true })}
            >
              <SelectTrigger aria-label="Project" className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {projects.map((p) => (
                  <SelectItem key={p.id} value={p.slug}>
                    {p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )
        }
      />
      <SettingsCard
        id="files"
        title="Files"
        description={`Checks in ${selected?.name ?? "the project"} refer to its files by name, under Starting state.`}
        headerActions={
          editable && (
            <Button size="sm" onClick={() => setAdding(true)}>
              <Plus /> Add file
            </Button>
          )
        }
        hint={`${files.length} ${files.length === 1 ? "file" : "files"}`}
        list={
          <DataTable
            bare
            label="Browser files"
            rows={files}
            rowKey={(file) => file.id}
            empty={
              <EmptyState
                icon={FileJson}
                title="No browser files yet"
                description="Add a storage state so a check can start signed in."
              />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                width: "w-48 max-w-48",
                cell: (file) => <Truncate className="font-mono type-meta font-medium">{file.name}</Truncate>,
              },
              {
                id: "kind",
                header: "Kind",
                hideBelow: "xl",
                width: "w-32",
                cell: (file) => <span className="text-muted-foreground">{KINDS[file.kind].label}</span>,
              },
              {
                id: "holds",
                header: "Holds",
                grow: true,
                hideBelow: "sm",
                cell: (file) => <Truncate className="text-muted-foreground">{holds(file)}</Truncate>,
              },
              {
                id: "used",
                header: "Used by",
                width: "w-44 max-w-44",
                cell: (file) =>
                  file.usedBy.length === 0 ? (
                    <span className="text-faint">No check uses it</span>
                  ) : (
                    <span className="flex min-w-0 items-center gap-1.5">
                      <Link
                        to="/$org/$project/checks/$checkId"
                        params={{ org, project, checkId: file.usedBy[0]!.id }}
                        className="min-w-0 truncate text-link hover:underline"
                      >
                        {file.usedBy[0]!.name}
                      </Link>
                      {file.usedBy.length > 1 && (
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <span className="shrink-0 text-muted-foreground tabular-nums" tabIndex={0}>
                              +{file.usedBy.length - 1}
                            </span>
                          </TooltipTrigger>
                          <TooltipContent>{file.usedBy.map((check) => check.name).join(", ")}</TooltipContent>
                        </Tooltip>
                      )}
                    </span>
                  ),
              },
              {
                id: "size",
                header: "Size",
                align: "end",
                hideBelow: "xl",
                cell: (file) => <span className="text-muted-foreground tabular-nums">{size(file.size)}</span>,
              },
              {
                id: "updated",
                header: "Updated",
                align: "end",
                hideBelow: "md",
                cell: (file) => <Timestamp iso={file.updatedAt} className="text-muted-foreground" />,
              },
              {
                id: "actions",
                header: <span className="sr-only">Actions</span>,
                align: "end",
                cell: (file) =>
                  editable && (
                    <div className="flex justify-end gap-1">
                      <Button variant="ghost" size="sm" onClick={() => setReplacing(file)}>
                        Replace
                      </Button>
                      <ConfirmDialog
                        title={`Delete ${file.name}?`}
                        description={
                          file.usedBy.length > 0
                            ? `${file.usedBy.map((c) => c.name).join(", ")} still ${file.usedBy.length === 1 ? "uses" : "use"} it, so it cannot be deleted until they point elsewhere.`
                            : "Its content is gone for good; add it again to use it."
                        }
                        action="Delete file"
                        onConfirm={() => remove.mutateAsync(file.id)}
                      >
                        <Button variant="ghost" size="icon-sm" aria-label={`Delete ${file.name}`}>
                          <Trash2 />
                        </Button>
                      </ConfirmDialog>
                    </div>
                  ),
              },
            ]}
          />
        }
      />
      <AddFileDialog org={org} project={project} open={adding} onOpenChange={setAdding} />
      <ReplaceFileDialog
        org={org}
        project={project}
        file={replacing}
        onOpenChange={(open) => !open && setReplacing(undefined)}
      />
    </>
  );
}
