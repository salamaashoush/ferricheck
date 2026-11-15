declare module "virtual:docs" {
  import type { ApiSummary, CliArg, CliSummary, DocsPage, DocsSummary, GeneratedPage } from "#/docs/shared";
  export const summaries: DocsSummary[];
  export const pages: Record<string, () => Promise<{ default: DocsPage }>>;
  export const generated: Record<string, () => Promise<{ default: GeneratedPage }>>;
  export const cli: { global: CliArg[]; connection: CliArg[]; commands: CliSummary[] };
  export const server: { global: CliArg[]; commands: CliSummary[] };
  export const api: ApiSummary[];
}

declare module "virtual:docs/search" {
  const index: string;
  export default index;
}
