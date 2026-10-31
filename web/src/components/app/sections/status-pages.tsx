import { Link, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ExternalLink, Megaphone, Plus } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery, statusPagesQuery } from "#/api/queries";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import { SearchField } from "#/components/app/toolbar";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { Page, PageHeader } from "#/components/app/page";
import { StatusBadge } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useGateRights, useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const statusPagesSearch = z.object({
  create: z.boolean().optional(),
  q: z.string().optional(),
  project: z.array(z.string()).optional().catch(undefined),
});

export type StatusPagesSearch = z.infer<typeof statusPagesSearch>;

function columns(org: string, projectName: Map<string, string> | null): Column<Schemas["StatusPage"]>[] {
  return [
    {
      id: "title",
      header: "Page",
      grow: true,
      cell: (page) => (
        <div className="flex min-w-0 items-baseline gap-3">
          <Link to="/$org/status-pages/$pageId" params={{ org, pageId: page.id }} className={`truncate ${rowLink}`}>
            {page.title}
          </Link>
          <span className="hidden truncate font-mono type-meta text-faint sm:inline">
            {page.customDomain ?? `/status/${page.slug}`}
          </span>
        </div>
      ),
    },
    {
      id: "status",
      header: "Readers see",
      width: "w-40",
      cell: (page) =>
        page.published ? <StatusBadge status={page.status} /> : <StatusBadge status="draft" label="Not published" />,
    },
    {
      id: "reports",
      header: "Open reports",
      align: "end",
      width: "w-32",
      hideBelow: "sm",
      cell: (page) => (
        <span className="text-muted-foreground tabular-nums">
          {page.openReports}
          {page.drafts > 0 && <span className="text-warn-foreground"> +{page.drafts} draft</span>}
        </span>
      ),
    },
    {
      id: "components",
      header: "Components",
      align: "end",
      width: "w-28",
      hideBelow: "sm",
      cell: (page) => <span className="text-muted-foreground tabular-nums">{page.components}</span>,
    },
    ...(projectName
      ? [
          {
            id: "projects",
            header: "Projects",
            width: "w-56 max-w-56",
            hideBelow: "lg",
            cell: (page: Schemas["StatusPage"]) => (
              <Truncate className="text-muted-foreground">
                {page.projects.map((slug) => projectName.get(slug) ?? slug).join(", ")}
              </Truncate>
            ),
          } satisfies Column<Schemas["StatusPage"]>,
        ]
      : []),
    {
      id: "open",
      header: <span className="sr-only">Open</span>,
      width: "w-10",
      cell: (page) =>
        page.published && (
          <Button variant="ghost" size="icon-sm" asChild className={aboveRowLink}>
            <a href={`/status/${page.slug}`} target="_blank" rel="noreferrer" aria-label={`Open ${page.title}`}>
              <ExternalLink />
            </a>
          </Button>
        ),
    },
  ];
}

function NewPageDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const [title, setTitle] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/status-pages", {
          params: { path: { org } },
          body: { title, description: "" },
        }),
      ),
    {
      invalidates: [[...keys.org(org), "status-pages"]],
      onSuccess: (page) => void navigate({ to: "/$org/status-pages/$pageId", params: { org, pageId: page.id } }),
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setTitle("");
      }}
      size="sm"
      title="New status page"
      description="It starts as a draft; publish it once its components are in place."
      submitLabel="Create page"
      errorTitle="Page not created"
      submitDisabled={!title.trim()}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="new-page-title">Title</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="new-page-title"
              placeholder="Acme Status"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

/**
 * The organization's status pages, or inside a project the pages that show
 * one of its checks. Making one is the organization's, for whoever may.
 */
export function StatusPagesSection({
  org,
  project,
  search,
  onSearch: set,
}: {
  org: string;
  project: string | null;
  search: StatusPagesSearch;
  onSearch: (patch: Partial<StatusPagesSearch>) => void;
}) {
  const facet = project ? [project] : (search.project ?? []);
  const { data: pages } = useSuspenseQuery(statusPagesQuery(org, facet));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [creating, setCreating] = useCreateDialog();
  const edit = useRights(org).org("status_pages.edit");
  const member = useGateRights(org).member;
  const name = projects.find((p) => p.slug === project)?.name;
  const needle = search.q?.trim().toLowerCase();
  const shown = needle
    ? pages.filter((page) =>
        [page.title, page.slug, page.customDomain].some((text) => text?.toLowerCase().includes(needle)),
      )
    : pages;
  const active = [needle, !project && facet.length].filter(Boolean).length;
  const clear = () => set({ q: undefined, project: undefined });
  const create = edit && (
    <Button onClick={() => setCreating(true)}>
      <Plus /> New status page
    </Button>
  );
  const empty =
    active > 0 ? (
      <EmptyState
        icon={Megaphone}
        title={needle ? `No status pages match "${search.q}"` : "No status pages match these filters"}
        description="Clear the filters to see every status page."
        action={
          <Button variant="outline" size="sm" onClick={clear}>
            Clear filters
          </Button>
        }
      />
    ) : project ? (
      <EmptyState
        icon={Megaphone}
        title={`No status page shows a check of ${name ?? project}`}
        description="A page lists the checks its components follow; add one of this project's to a page to see it here."
        action={create}
      />
    ) : member ? (
      <EmptyState
        icon={Megaphone}
        title="No status pages yet"
        description={
          edit
            ? "Create one to show your users which parts of your service work."
            : "An owner or admin can create one to show your users which parts of your service work."
        }
        action={create}
      />
    ) : (
      <EmptyState
        icon={Megaphone}
        title="No status page shows a check of your projects"
        description="You see the pages that follow a check of a project you reach."
      />
    );
  return (
    <Page>
      <PageHeader
        title="Status pages"
        description={
          project
            ? `The public pages showing checks of ${name ?? project}, and what you are doing about the rest.`
            : "A public page showing your users which parts of your service work, and what you are doing about the rest."
        }
        actions={pages.length > 0 && create}
      />
      {(pages.length > 0 || active > 0) && (
        <FilterBar active={active} onClear={clear}>
          <SearchField
            value={search.q ?? ""}
            onChange={(value) => set({ q: value || undefined })}
            placeholder="Search status pages"
            label="Filter status pages"
          />
          {!project && projects.length > 1 && (
            <FacetFilter
              title="Project"
              options={projects.map((p) => ({ value: p.slug, label: p.name }))}
              value={facet}
              onChange={(value) => set({ project: value.length > 0 ? value : undefined })}
            />
          )}
        </FilterBar>
      )}
      <DataTable
        label="Status pages"
        rows={shown}
        rowKey={(page) => page.id}
        columns={columns(org, project ? null : new Map(projects.map((p) => [p.slug, p.name])))}
        empty={empty}
      />
      {edit && <NewPageDialog org={org} open={creating} onOpenChange={setCreating} />}
    </Page>
  );
}
