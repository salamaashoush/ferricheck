import { createFileRoute } from "@tanstack/react-router";
import { queryOptions, useSuspenseQuery } from "@tanstack/react-query";
import { ApiError, api, unwrap } from "#/api/client";
import { SITE_META } from "#/components/site/meta";
import { Pricing } from "#/components/site/pricing";
import { seo } from "#/lib/site";
import { Tooltips } from "#/components/app/chrome";

const PATH = "/pricing";

const publicPlansQuery = queryOptions({
  queryKey: ["public-plans"],
  queryFn: async () => {
    try {
      return await unwrap(api.GET("/api/v1/public/plans"));
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) return null;
      throw error;
    }
  },
  staleTime: 300_000,
});

export const Route = createFileRoute("/_site/pricing")({
  loader: async ({ context }) => {
    await context.queryClient.ensureQueryData(publicPlansQuery);
    return context.site;
  },
  head: ({ loaderData }) => {
    const page = SITE_META[PATH]!;
    return seo(loaderData, { title: page.metaTitle, description: page.description, path: PATH });
  },
  component: Page,
});

function Page() {
  return (
    <Tooltips>
      <PagePage />
    </Tooltips>
  );
}

function PagePage() {
  const site = Route.useLoaderData();
  const { data: catalogue } = useSuspenseQuery(publicPlansQuery);
  return <Pricing catalogue={catalogue} origin={site.origin} />;
}
