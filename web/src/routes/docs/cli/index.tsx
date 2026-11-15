import { Link, createFileRoute } from "@tanstack/react-router";
import { cli, generated, pages } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { ArgList, CommandList, Intro, RefHeading } from "#/components/app/docs/reference";
import { PageSkeleton } from "#/components/app/skeletons";
import { CLI_BINARY } from "#/docs/shared";

export const Route = createFileRoute("/docs/cli/")({
  loader: async () => ({
    intro: (await pages["/docs/cli"]!()).default,
    markdown: (await generated["/docs/cli"]!()).default.markdown,
  }),
  head: ({ loaderData }) => ({
    meta: [
      { title: "CLI · Reference · Docs · ferricheck" },
      ...(loaderData ? [{ name: "description", content: loaderData.intro.summary }] : []),
    ],
  }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: CliIndex,
});

function CliIndex() {
  const { intro, markdown } = Route.useLoaderData();
  return (
    <DocsArticle
      path="/docs/cli"
      title={intro.title}
      summary={intro.summary}
      headings={[
        ...intro.headings,
        { id: "global-options", label: "Every command takes", level: 2 },
        { id: "connection-options", label: "Connection options", level: 2 },
        { id: "driving-ferricheck", label: "Driving ferricheck", level: 2 },
        { id: "running-ferricheck", label: "Running ferricheck", level: 2 },
      ]}
      markdown={markdown}
    >
      <Intro page={intro} />
      <RefHeading id="global-options">Every command takes</RefHeading>
      <ArgList args={cli.global} />
      <RefHeading id="connection-options">Connection options</RefHeading>
      <p className="mb-3 max-w-[72ch] type-prose text-muted-foreground">
        Every command that talks to a server takes these. A login made with{" "}
        <code className="font-mono type-meta">ferricheck login</code> fills them in, so they matter in CI and scripts.
      </p>
      <ArgList args={cli.connection} />
      <RefHeading id="driving-ferricheck">Driving ferricheck</RefHeading>
      <CommandList
        binary={CLI_BINARY}
        commands={cli.commands.filter((command) => command.path.length === 1 && !command.operating)}
      />
      <RefHeading id="running-ferricheck">Running ferricheck</RefHeading>
      <p className="mb-3 max-w-[72ch] type-prose text-muted-foreground">
        The same binary runs a private location&rsquo;s runners and tunnel agents. A self-hosted control plane is{" "}
        <Link to="/docs/server" className="text-link hover:underline">
          ferricheck-server
        </Link>
        .
      </p>
      <CommandList
        binary={CLI_BINARY}
        commands={cli.commands.filter((command) => command.path.length === 1 && command.operating)}
      />
    </DocsArticle>
  );
}
