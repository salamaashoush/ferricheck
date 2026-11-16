import { createFileRoute, notFound, redirect } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import { resolveQuery } from "#/api/queries";

type Kind = Schemas["ObjectKind"];

const KINDS: readonly Kind[] = [
  "check",
  "run",
  "incident",
  "suite",
  "suite_run",
  "test",
  "session",
  "recording",
  "agent_run",
  "tunnel",
];

const kind = (value: string): value is Kind => (KINDS as readonly string[]).includes(value);

/**
 * An object by its id alone, for links made where its project is not known
 * (an email digest, a status page's internal link): sends the caller to its
 * page under the project it is in now.
 */
export const Route = createFileRoute("/_app/$org/go/$kind/$id")({
  loader: async ({ context, params }) => {
    if (!kind(params.kind)) throw notFound();
    const found = await context.queryClient.fetchQuery(resolveQuery(params.org, params.kind, params.id));
    // The server says where the object's page is: a suite's run and test sit under the suite.
    throw redirect({ href: `/${params.org}/${found.projectSlug}/${found.path}`, replace: true });
  },
});
