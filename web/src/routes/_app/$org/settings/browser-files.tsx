import { createFileRoute, Link } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { FileJson, Plus, Trash2, Upload } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { browserFilesQuery, keys, projectsQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { size } from "#/components/app/run/common";
import { PageSkeleton } from "#/components/app/skeletons";
import { SegmentedControl } from "#/components/app/toolbar";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";
import { count } from "#/lib/format";
import { ActionError } from "#/components/app/inline-alert";

type BrowserFile = Schemas["BrowserFile"];
type Kind = Schemas["BrowserFileKind"];

export const Route = createFileRoute("/_app/$org/settings/browser-files")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(browserFilesQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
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
      />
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

function BrowserFiles() {
  const { org } = Route.useParams();
  const { data: files } = useSuspenseQuery(browserFilesQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [project, setProject] = useState(projects[0]?.id ?? "");
  const [kind, setKind] = useState<Kind>("storage_state");
  const [name, setName] = useState("");
  const [content, setContent] = useState("");
  const [replacing, setReplacing] = useState<BrowserFile>();
  const [replacement, setReplacement] = useState("");
  const invalidates = [[...keys.org(org), "browser-files"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/browser-files", {
          params: { path: { org } },
          body: { projectId: project, kind, name: name.trim(), content },
        }),
      ),
    {
      success: (file) => `${file.name} saved`,
      invalidates,
      onSuccess: () => {
        setName("");
        setContent("");
      },
      inline: true,
    },
  );
  const update = useAction(
    (id: string) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/browser-files/{id}", {
          params: { path: { org, id } },
          body: { content: replacement },
        }),
      ),
    {
      success: (file) => `${file.name} replaced`,
      invalidates,
      onSuccess: () => {
        setReplacing(undefined);
        setReplacement("");
      },
      inline: true,
    },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/browser-files/{id}", { params: { path: { org, id } } })),
    { success: "File deleted", invalidates },
  );
  const projectName = new Map(projects.map((p) => [p.id, p.name]));
  const ready = Boolean(project && name.trim() && content.trim());

  return (
    <Narrow>
      <PageHeader
        title="Browser files"
        description="Files a project's browser checks start from: a storage state, so a page starts signed in, and HAR archives to answer requests from. They are encrypted at rest like secrets, never shown again, and reach a runner only inside the job of a check that names them."
      />
      <form
        method="post"
        onSubmit={(event) => {
          event.preventDefault();
          if (ready) create.mutate(undefined);
        }}
      >
        <FormSection
          title="Add a file"
          description="Checks of the project refer to it by name, under Starting state."
          actions={
            <Button type="submit" size="sm" disabled={!ready || create.isPending}>
              <Plus /> Add file
            </Button>
          }
        >
          <ActionError action={create} title="File not added" />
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
              <Input
                id="file-name"
                placeholder={kind === "har" ? "checkout.har" : "signed-in"}
                value={name}
                onChange={(e) => setName(e.target.value.replace(/[^A-Za-z0-9._-]/g, "-"))}
                className="font-mono"
              />
              <FieldDescription>Letters, digits, dots, dashes and underscores.</FieldDescription>
            </Field>
            <Field>
              <FieldLabel>Project</FieldLabel>
              <Select value={project} onValueChange={setProject}>
                <SelectTrigger aria-label="Project">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {projects.map((p) => (
                    <SelectItem key={p.id} value={p.id}>
                      {p.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>Only its checks can use the file.</FieldDescription>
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
        </FormSection>
      </form>

      <Section id="files" title="Files">
        <DataTable
          label="Browser files"
          rows={files}
          rowKey={(file) => file.id}
          empty={
            <EmptyState
              icon={FileJson}
              title="No browser files yet"
              description="Add a storage state above so a check can start signed in."
            />
          }
          columns={[
            {
              id: "name",
              header: "Name",
              cell: (file) => (
                <div className="flex min-w-0 flex-col py-1">
                  <span className="truncate font-mono type-meta font-medium">{file.name}</span>
                  <span className="truncate type-meta text-muted-foreground">
                    {KINDS[file.kind].label}, {projectName.get(file.projectId) ?? "a project"}
                  </span>
                </div>
              ),
            },
            {
              id: "holds",
              header: "Holds",
              grow: true,
              hideBelow: "sm",
              cell: (file) => (
                <div className="flex min-w-0 flex-col py-1">
                  <span className="truncate text-muted-foreground">{holds(file)}</span>
                  <span className="truncate type-meta text-faint">
                    {file.usedBy.length === 0 ? (
                      "No check uses it"
                    ) : (
                      <>
                        Used by{" "}
                        {file.usedBy.map((check, index) => (
                          <span key={check.id}>
                            {index > 0 && ", "}
                            <Link
                              to="/$org/checks/$checkId"
                              params={{ org, checkId: check.id }}
                              className="text-link hover:underline"
                            >
                              {check.name}
                            </Link>
                          </span>
                        ))}
                      </>
                    )}
                  </span>
                </div>
              ),
            },
            {
              id: "size",
              header: "Size",
              align: "end",
              hideBelow: "md",
              cell: (file) => <span className="text-muted-foreground tabular-nums">{size(file.size)}</span>,
            },
            {
              id: "updated",
              header: "Updated",
              hideBelow: "md",
              cell: (file) => <Timestamp iso={file.updatedAt} className="text-muted-foreground" />,
            },
            {
              id: "actions",
              header: <span className="sr-only">Actions</span>,
              align: "end",
              cell: (file) => (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => {
                      setReplacement("");
                      update.reset();
                      setReplacing(file);
                    }}
                  >
                    Replace
                  </Button>
                  <Confirm
                    title={`Delete ${file.name}?`}
                    description={
                      file.usedBy.length > 0
                        ? `${file.usedBy.map((c) => c.name).join(", ")} still ${file.usedBy.length === 1 ? "uses" : "use"} it, so it cannot be deleted until they point elsewhere.`
                        : "Its content is gone for good; add it again to use it."
                    }
                    action="Delete file"
                    onConfirm={() => remove.mutate(file.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Delete ${file.name}`}>
                      <Trash2 />
                    </Button>
                  </Confirm>
                </div>
              ),
            },
          ]}
        />
      </Section>

      <Dialog open={!!replacing} onOpenChange={(open) => !open && setReplacing(undefined)}>
        <DialogContent>
          {replacing && (
            <form
              method="post"
              className="flex flex-col gap-4"
              onSubmit={(event) => {
                event.preventDefault();
                if (replacement.trim()) update.mutate(replacing.id);
              }}
            >
              <DialogHeader>
                <DialogTitle>Replace {replacing.name}</DialogTitle>
                <DialogDescription>
                  Checks that use it read the new content from their next run. The old content is not kept.
                </DialogDescription>
              </DialogHeader>
              <ActionError action={update} title="File not replaced" />
              <Field>
                <FieldLabel htmlFor="replace-content">New content</FieldLabel>
                <JsonInput
                  id="replace-content"
                  label="Replacement file to upload"
                  value={replacement}
                  onChange={setReplacement}
                  placeholder={KINDS[replacing.kind].placeholder}
                />
              </Field>
              <DialogFooter>
                <Button type="button" variant="outline" onClick={() => setReplacing(undefined)}>
                  Cancel
                </Button>
                <Button type="submit" disabled={!replacement.trim() || update.isPending}>
                  Replace file
                </Button>
              </DialogFooter>
            </form>
          )}
        </DialogContent>
      </Dialog>
    </Narrow>
  );
}
