import { createFileRoute } from "@tanstack/react-router";
import { SITE_META } from "#/components/site/meta";
import { sitePages } from "#/components/site/content";
import { ProductPage } from "#/components/site/product-page";
import { seo } from "#/lib/site";

const PATH = "/product/browser-sessions";

export const Route = createFileRoute("/_site/product/browser-sessions")({
  loader: ({ context }) => context.site,
  head: ({ loaderData }) => {
    const page = SITE_META[PATH]!;
    return seo(loaderData, { title: page.metaTitle, description: page.description, path: PATH });
  },
  component: Page,
});

function Page() {
  const site = Route.useLoaderData();
  return <ProductPage page={sitePages(site.origin)[PATH]!} origin={site.origin} />;
}
