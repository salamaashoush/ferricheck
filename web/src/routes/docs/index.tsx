import { Link, createFileRoute } from "@tanstack/react-router";
import { pages } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { DocsContent } from "#/components/app/docs/render";
import { PageSkeleton } from "#/components/app/skeletons";
import { DOCS } from "#/docs/nav";
import type { DocsGroup } from "#/docs/nav";

export const Route = createFileRoute("/docs/")({
  loader: async () => (await pages["/docs"]!()).default,
  head: ({ loaderData }) => ({
    meta: [
      { title: "Docs · ferricheck" },
      ...(loaderData ? [{ name: "description", content: loaderData.summary }] : []),
    ],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: Landing,
});

/** Every group with its pages, as auto-filling columns so a wide window gets more of them. */
function EveryPage() {
  return (
    <section aria-labelledby="every-page" className="mt-10">
      <h2 id="every-page" className="mb-3 type-heading">
        Every page
      </h2>
      <div className="grid grid-cols-[repeat(auto-fill,minmax(15rem,1fr))] gap-x-8 gap-y-6">
        {(DOCS as readonly DocsGroup[]).map((group) => (
          <div key={group.slug}>
            <p className="mb-2 max-w-[72ch] type-label text-faint">{group.title}</p>
            <ul className="flex flex-col gap-1.5">
              {group.pages.map((page) => {
                const path = page.href ?? `/docs/${group.slug}/${page.slug}`;
                return (
                  <li key={path}>
                    <Link to={path as "/docs"} className="text-link underline-offset-4 hover:underline">
                      {page.title}
                    </Link>
                  </li>
                );
              })}
            </ul>
          </div>
        ))}
      </div>
    </section>
  );
}

function Landing() {
  const page = Route.useLoaderData();
  return (
    <DocsArticle
      path="/docs"
      title={page.title}
      summary={page.summary}
      headings={[...page.headings, { id: "every-page", label: "Every page", level: 2 }]}
      markdown={page.markdown}
    >
      <DocsContent tree={page.tree} />
      <EveryPage />
    </DocsArticle>
  );
}
