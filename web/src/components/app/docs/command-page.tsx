import { notFound } from "@tanstack/react-router";
import { generated } from "virtual:docs";
import { DocsArticle } from "#/components/app/docs/article";
import { CliCommandView, CliExamples } from "#/components/app/docs/reference";
import type { Binary, CliPage, GeneratedPage } from "#/docs/shared";
import { commandPath } from "#/docs/shared";

/** A command's generated page under `binary`'s reference, with the trail to it through its parent command. */
export async function loadCommandPage(binary: Binary, splat: string | undefined) {
  const path = `${binary.base}/${splat ?? ""}`.replace(/\/$/, "");
  const load = generated[path];
  if (!load) throw notFound();
  const page = (await load()).default;
  const command = page.data as CliPage;
  const crumbs = command.parent
    ? [
        {
          id: "parent",
          label: `${binary.name} ${command.parent.path.join(" ")}`,
          to: commandPath(binary, command.parent),
        },
        { id: path, label: page.title, to: path },
      ]
    : [{ id: path, label: page.title, to: path }];
  return { ...page, command, crumbs };
}

export function CommandArticle({ page }: { page: GeneratedPage & { command: CliPage } }) {
  return (
    <DocsArticle
      path={page.path}
      title={page.title}
      summary={page.summary}
      headings={[]}
      markdown={page.markdown}
      aside={page.command.examples.length ? <CliExamples command={page.command} /> : undefined}
    >
      <CliCommandView command={page.command} />
    </DocsArticle>
  );
}
