import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ExternalLink, Megaphone, Plus } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, statusPagesQuery } from "#/api/queries";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Narrow, Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { ActionError } from "#/components/app/inline-alert";

export const Route = createFileRoute("/_app/$org/status-pages/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(statusPagesQuery(params.org)),
  head: () => ({ meta: [{ title: "Status pages · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: StatusPages,
});

function columns(org: string): Column<Schemas["StatusPage"]>[] {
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
          <span className="hidden truncate font-mono type-meta text-faint sm:inline">/status/{page.slug}</span>
        </div>
      ),
    },
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (page) => <StatusBadge status={page.published ? "published" : "draft"} />,
    },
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

function StatusPages() {
  const { org } = Route.useParams();
  const navigate = useNavigate();
  const { data: pages } = useSuspenseQuery(statusPagesQuery(org));
  const [title, setTitle] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/status-pages", {
          params: { path: { org } },
          body: { title, description: "", published: false },
        }),
      ),
    {
      invalidates: [[...keys.org(org), "status-pages"]],
      onSuccess: (page) => void navigate({ to: "/$org/status-pages/$pageId", params: { org, pageId: page.id } }),
      inline: true,
    },
  );
  return (
    <Page>
      <PageHeader
        title="Status pages"
        description="A public page showing your users which parts of your service work, and what you are doing about the rest."
      />
      <Narrow>
        <form
          method="post"
          onSubmit={(event) => {
            event.preventDefault();
            if (title.trim()) create.mutate(undefined);
          }}
        >
          <FormSection
            title="New status page"
            description="It starts as a draft; publish it once its components are in place."
            actions={
              <Button type="submit" size="sm" disabled={!title.trim() || create.isPending}>
                <Plus /> Create page
              </Button>
            }
          >
            <ActionError action={create} title="Page not created" />
            <Field>
              <FieldLabel htmlFor="new-page-title">Title</FieldLabel>
              <Input
                id="new-page-title"
                placeholder="Acme Status"
                value={title}
                onChange={(e) => setTitle(e.target.value)}
              />
            </Field>
          </FormSection>
        </form>
      </Narrow>
      <Section id="pages" title="Pages">
        <DataTable
          label="Status pages"
          rows={pages}
          rowKey={(page) => page.id}
          columns={columns(org)}
          empty={
            <EmptyState
              icon={Megaphone}
              title="No status pages yet"
              description="Create one above to show your users which parts of your service work."
            />
          }
        />
      </Section>
    </Page>
  );
}
