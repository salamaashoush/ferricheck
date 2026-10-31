import { createFileRoute, notFound, redirect } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import { resolveQuery } from "#/api/queries";

type Kind = Schemas["ObjectKind"];

/** Each kind's page under its project, by the segments after the project. */
const PAGES: Record<Kind, (id: string) => string> = {
  check: (id) => `checks/${id}`,
  run: (id) => `runs/${id}`,
  incident: (id) => `incidents/${id}`,
  suite_run: (id) => `suites/${id}`,
  test: (id) => `suites/tests/${id}`,
  session: (id) => `sessions/${id}`,
  recording: (id) => `recordings/${id}`,
  draft: (id) => `drafts/${id}`,
  tunnel: (id) => `settings/tunnels/${id}`,
};

const kind = (value: string): value is Kind => Object.hasOwn(PAGES, value);

/**
 * An object by its id alone, for links made where its project is not known
 * (an email digest, a status page's internal link): sends the caller to its
 * page under the project it is in now.
 */
export const Route = createFileRoute("/_app/$org/go/$kind/$id")({
  loader: async ({ context, params }) => {
    if (!kind(params.kind)) throw notFound();
    const found = await context.queryClient.fetchQuery(resolveQuery(params.org, params.kind, params.id));
    throw redirect({ href: `/${params.org}/${found.projectSlug}/${PAGES[params.kind](params.id)}`, replace: true });
  },
});
