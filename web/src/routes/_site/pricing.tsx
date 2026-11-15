import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { plansQuery } from "#/api/queries";
import { SITE_META } from "#/components/site/meta";
import { Pricing } from "#/components/site/pricing";
import { seo } from "#/lib/site";
import { Tooltips } from "#/components/app/chrome";

const PATH = "/pricing";

export const Route = createFileRoute("/_site/pricing")({
  loader: async ({ context }) => {
    await context.queryClient.ensureQueryData(plansQuery);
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
  const { data: catalogue } = useSuspenseQuery(plansQuery);
  return <Pricing catalogue={catalogue} origin={site.origin} />;
}
