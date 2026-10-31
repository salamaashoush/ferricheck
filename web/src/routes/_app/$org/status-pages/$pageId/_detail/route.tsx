import { Outlet, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { statusPageQuery } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatStrip } from "#/components/app/stat";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { useRights } from "#/hooks/use-rights";
import { StatusPageActions } from "../-editor";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/_detail")({
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: StatusPageDetail,
});

function StatusPageDetail() {
  const { org, pageId } = Route.useParams();
  const { data: page } = useSuspenseQuery(statusPageQuery(org, pageId));
  const edit = useRights(org).org("status_pages.edit");
  const params = { org, pageId };
  const down = page.status === "major_outage" ? "bad" : page.status === "operational" ? undefined : "warn";
  return (
    <Page>
      <PageHeader
        title={page.title}
        meta={[
          <StatusBadge key="published" status={page.published ? "published" : "draft"} />,
          <span key="address" className="font-mono type-meta">
            {page.customDomain ?? `/status/${page.slug}`}
          </span>,
        ]}
        actions={<StatusPageActions org={org} page={page} />}
      />
      <div className="mt-6">
        <StatStrip
          items={[
            {
              label: "Readers see",
              value: page.status === "operational" ? "All operational" : statusLabel(page.status),
              tone: down,
            },
            {
              label: "Open reports",
              value: page.openReports,
              tone: page.openReports > 0 ? "warn" : undefined,
              sub:
                page.drafts > 0
                  ? `${page.drafts} ${page.drafts === 1 ? "draft waits" : "drafts wait"} for you`
                  : undefined,
            },
            { label: "Subscribers", value: page.subscribers },
            { label: "Components", value: page.components },
          ]}
        />
      </div>
      <DetailTabs
        label="Status page"
        tabs={[
          {
            label: "Reports",
            to: "/$org/status-pages/$pageId",
            params,
            count: page.openReports + page.drafts || undefined,
          },
          { label: "Components", to: "/$org/status-pages/$pageId/components", params, count: page.components },
          {
            label: "Subscribers",
            to: "/$org/status-pages/$pageId/subscribers",
            params,
            count: page.subscribers,
            hidden: !edit,
          },
          { label: "Settings", to: "/$org/status-pages/$pageId/settings", params },
        ]}
      >
        <Outlet />
      </DetailTabs>
    </Page>
  );
}
