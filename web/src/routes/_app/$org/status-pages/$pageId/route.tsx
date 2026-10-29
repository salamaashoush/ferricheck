import { Outlet, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { ExternalLink } from "lucide-react";
import { checksQuery, noticesQuery, statusPageQuery } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Button } from "#/components/ui/button";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId")({
  loader: async ({ context, params }) => {
    const [page] = await Promise.all([
      context.queryClient.ensureQueryData(statusPageQuery(params.org, params.pageId)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
      context.queryClient.ensureQueryData(noticesQuery(params.org, params.pageId)),
    ]);
    return { crumb: page.title };
  },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: StatusPageEditor,
});

function StatusPageEditor() {
  const { org, pageId } = Route.useParams();
  const { data: page } = useSuspenseQuery(statusPageQuery(org, pageId));
  const notices = useQuery(noticesQuery(org, pageId)).data;
  const params = { org, pageId };
  return (
    <Page size="narrow">
      <PageHeader
        title={page.title}
        meta={[
          <StatusBadge key="status" status={page.published ? "published" : "draft"} />,
          <span key="slug" className="font-mono type-meta">
            /status/{page.slug}
          </span>,
        ]}
        actions={
          <Button variant="outline" asChild>
            <a href={`/status/${page.slug}`} target="_blank" rel="noreferrer">
              <ExternalLink /> View page
            </a>
          </Button>
        }
      />
      <DetailTabs
        label="Status page"
        tabs={[
          {
            label: "Components",
            to: "/$org/status-pages/$pageId",
            params,
            count: page.components.length,
          },
          {
            label: "Notices",
            to: "/$org/status-pages/$pageId/notices",
            params,
            count: notices?.filter((notice) => notice.status !== "resolved").length,
          },
          { label: "Settings", to: "/$org/status-pages/$pageId/settings", params },
        ]}
      >
        <Outlet />
      </DetailTabs>
    </Page>
  );
}
