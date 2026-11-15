import { DocsArticle } from "#/components/app/docs/article";
import { CliCommandView, CliExamples } from "#/components/app/docs/reference";
import type { CliPage, GeneratedPage } from "#/docs/shared";

/** A command's page of the CLI's or the server's reference: usage, options and subcommands, examples beside. */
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
