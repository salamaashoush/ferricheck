import { createFileRoute } from "@tanstack/react-router";
import { generated, pages, server } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { ArgList, CommandList, Intro, RefHeading } from "#/components/app/docs/reference";
import { PageSkeleton } from "#/components/app/skeletons";
import { SERVER_BINARY } from "#/docs/shared";

export const Route = createFileRoute("/docs/server/")({
  loader: async () => ({
    intro: (await pages["/docs/server"]!()).default,
    markdown: (await generated["/docs/server"]!()).default.markdown,
  }),
  head: ({ loaderData }) => ({
    meta: [
      { title: "ferricheck-server · Reference · Docs · ferricheck" },
      ...(loaderData ? [{ name: "description", content: loaderData.intro.summary }] : []),
    ],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: ServerIndex,
});

function ServerIndex() {
  const { intro, markdown } = Route.useLoaderData();
  const top = server.commands.filter((command) => command.path.length === 1);
  return (
    <DocsArticle
      path="/docs/server"
      title={intro.title}
      summary={intro.summary}
      headings={[
        ...intro.headings,
        { id: "global-options", label: "Every command takes", level: 2 },
        { id: "serving", label: "Serving", level: 2 },
        { id: "administering", label: "Administering", level: 2 },
      ]}
      markdown={markdown}
    >
      <Intro page={intro} />
      <RefHeading id="global-options">Every command takes</RefHeading>
      <ArgList args={server.global} />
      <RefHeading id="serving">Serving</RefHeading>
      <CommandList binary={SERVER_BINARY} commands={top.filter((command) => command.operating)} />
      <RefHeading id="administering">Administering</RefHeading>
      <p className="mb-3 max-w-[72ch] type-prose text-muted-foreground">
        Each runs once and exits. All but <code className="font-mono type-meta">openapi</code> run where the control
        plane&rsquo;s database is.
      </p>
      <CommandList binary={SERVER_BINARY} commands={top.filter((command) => !command.operating)} />
    </DocsArticle>
  );
}
