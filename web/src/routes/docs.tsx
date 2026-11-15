import { Outlet, createFileRoute } from "@tanstack/react-router";
import { createMiddleware } from "@tanstack/react-start";
import { DocsShell } from "#/components/app/docs/shell";
import { CACHE_CONTROL, markdownOf, wantsMarkdown } from "#/docs/serve";
import { Chrome } from "#/components/app/chrome";

/**
 * Every docs page answers as Markdown at its path with `.md`, or to
 * `Accept: text/markdown`, and is cached as public: nothing in a docs page
 * depends on who reads it until the browser fills in their values.
 */
const docsResponses = createMiddleware().server(async ({ request, next }) => {
  const markdown = wantsMarkdown(request);
  if (markdown) {
    const response = await markdownOf(markdown.path, request);
    if (response) return response;
  }
  const result = await next();
  if (result.response.ok) {
    result.response.headers.set("cache-control", CACHE_CONTROL);
    result.response.headers.append("vary", "accept");
  }
  return result;
});

export const Route = createFileRoute("/docs")({
  server: { middleware: [docsResponses] },
  head: () => ({ meta: [{ title: "Docs · ferricheck" }] }),
  component: DocsLayout,
});

function DocsLayout() {
  return (
    <Chrome>
      <DocsLayoutPage />
    </Chrome>
  );
}

function DocsLayoutPage() {
  return (
    <DocsShell>
      <Outlet />
    </DocsShell>
  );
}
