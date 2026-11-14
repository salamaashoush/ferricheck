import { Link, useNavigate } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import { useInfiniteQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Sparkles } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { draftsQuery, keys, projectLocationsQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormDialog } from "#/components/app/dialog";
import { useAppForm } from "#/components/app/form";
import { Page, PageHeader } from "#/components/app/page";
import {
  NewInProject,
  ProjectFilter,
  facetOf,
  projectColumn,
  projectFacet,
  useProjectNames,
} from "#/components/app/scope";
import { FilterBar } from "#/components/app/filter-bar";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const draftsSearch = z.object({ create: z.boolean().optional(), project: projectFacet });

export type DraftsSearch = z.infer<typeof draftsSearch>;

/** AI drafts: a project's, or with `project` null every project's the caller reaches, with a Project facet. */
export function DraftsSection({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: DraftsSearch;
  onSearch: (patch: Partial<DraftsSearch>) => void;
}) {
  const rights = useRights(org);
  const edit = project !== null && rights.project(project, "checks.edit");
  const navigate = useNavigate();
  const facet = facetOf(project, search.project);
  const names = useProjectNames(org);
  const drafts = useInfiniteQuery(draftsQuery(org, project, facet));
  const rows = drafts.data?.pages.flatMap((page) => page.items);
  const [creating, setCreating] = useCreateDialog();
  const shown = columns(org);
  if (!project)
    shown.splice(
      2,
      0,
      projectColumn(org, names, (draft) => draft.projectSlug),
    );
  const newDraft = project ? (
    edit && (
      <Button onClick={() => setCreating(true)}>
        <Sparkles /> Draft with AI
      </Button>
    )
  ) : (
    <NewInProject
      org={org}
      project={null}
      action="checks.edit"
      label="Draft with AI"
      icon={<Sparkles />}
      open={(slug) =>
        void navigate({ to: "/$org/$project/drafts", params: { org, project: slug }, search: { create: true } })
      }
    />
  );
  const any = (rows?.length ?? 0) > 0;
  return (
    <Page>
      <PageHeader
        title="AI drafts"
        description="Describe what a user should be able to do. ferricheck opens the page, writes a browser check, and runs it until it passes."
        actions={(any || facet.length > 0) && newDraft}
      />
      {project && edit && <NewDraftDialog org={org} project={project} open={creating} onOpenChange={setCreating} />}
      {!project && (any || facet.length > 0) && (
        <FilterBar active={facet.length} onClear={() => set({ project: undefined })}>
          <ProjectFilter org={org} value={facet} onChange={(value) => set({ project: value })} />
        </FilterBar>
      )}
      <DataTable
        label="AI drafts"
        rows={rows}
        loading={drafts.isPending}
        error={drafts.error}
        onRetry={() => void drafts.refetch()}
        rowKey={(draft) => draft.id}
        columns={shown}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!drafts.hasNextPage}
              loading={drafts.isFetchingNextPage}
              onLoad={() => void drafts.fetchNextPage()}
            />
          )
        }
        empty={
          facet.length > 0 ? (
            <EmptyState
              title="No drafts in these projects."
              action={
                <Button variant="outline" size="sm" onClick={() => set({ project: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={Sparkles}
              title="No drafts yet"
              description="A draft turns a journey described in words into a browser check: ferricheck opens the page, writes the script and runs it until it passes."
              action={newDraft}
            />
          )
        }
      />
    </Page>
  );
}

/** The Draft with AI dialog: a journey in words, where it starts, and where and in what it runs. */
function NewDraftDialog({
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
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const online = locations.find((l) => l.status === "online") ?? locations[0];
  const form = useAppForm({
    defaultValues: {
      goal: "",
      url: "https://",
      locationId: online?.id ?? "",
      browser: "chromium" as "chromium" | "firefox" | "webkit",
    },
    validators: {
      onSubmit: z.object({
        goal: z.string().trim().min(10, "Describe the journey in a sentence or two"),
        url: z.url("Enter the page to start from"),
        locationId: z.string().min(1, "Pick a location"),
        browser: z.enum(["chromium", "firefox", "webkit"]),
      }),
    },
    onSubmit: async ({ value }) => {
      const draft = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/drafts", { params: { path: { org, project } }, body: value }),
      );
      await queryClient.invalidateQueries({ queryKey: keys.drafts(org) });
      await navigate({ to: "/$org/$project/drafts/$draftId", params: { org, project, draftId: draft.id } });
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title="Draft with AI"
      description="The model writes the script once; scheduled runs never call it."
      submitLabel="Write the check"
      errorTitle="Draft not started"
      form={form}
    >
      <FieldGroup>
        <form.AppField name="goal">
          {(field) => (
            <field.TextareaField
              label="Goal"
              rows={3}
              placeholder="A visitor can search for 'running shoes', open the first result and add it to the cart."
            />
          )}
        </form.AppField>
        <form.AppField name="url">{(field) => <field.TextField label="Start URL" />}</form.AppField>
        <div className="grid gap-4 sm:grid-cols-2">
          <form.Field name="locationId">
            {(field) => (
              <Field>
                <FieldLabel>Location</FieldLabel>
                <Select value={field.state.value} onValueChange={field.handleChange}>
                  <SelectTrigger aria-label="Location">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {locations.map((l) => (
                      <SelectItem key={l.id} value={l.id}>
                        {l.name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.Field name="browser">
            {(field) => (
              <Field>
                <FieldLabel>Browser</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as "chromium")}>
                  <SelectTrigger aria-label="Browser">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="chromium">Chromium</SelectItem>
                    <SelectItem value="firefox">Firefox</SelectItem>
                    <SelectItem value="webkit">WebKit</SelectItem>
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
        </div>
      </FieldGroup>
    </FormDialog>
  );
}

function columns(org: string): Column<Schemas["Draft"]>[] {
  return [
    { id: "status", header: "Status", width: "w-32", cell: (draft) => <StatusBadge status={draft.status} /> },
    {
      id: "goal",
      header: "Goal",
      grow: true,
      cell: (draft) => (
        <Link
          to="/$org/$project/drafts/$draftId"
          params={{ org, project: draft.projectSlug, draftId: draft.id }}
          className={`block truncate ${rowLink}`}
        >
          {draft.goal}
        </Link>
      ),
    },
    {
      id: "url",
      header: "Start URL",
      width: "w-72",
      hideBelow: "lg",
      cell: (draft) => <Truncate className="font-mono type-meta text-muted-foreground">{draft.url}</Truncate>,
    },
    {
      id: "started",
      header: "Started",
      align: "end",
      hideBelow: "sm",
      cell: (draft) => <Timestamp iso={draft.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
