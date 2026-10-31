import { createFileRoute } from "@tanstack/react-router";
import { statusPageQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId")({
  loader: async ({ context, params }) => {
    const page = await context.queryClient.ensureQueryData(statusPageQuery(params.org, params.pageId));
    return { crumb: page.title };
  },
});
