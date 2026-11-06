declare module "virtual:docs" {
  import type { DocsPage, DocsSummary } from "#/docs/shared";
  export const summaries: DocsSummary[];
  export const pages: Record<string, () => Promise<{ default: DocsPage }>>;
}

declare module "virtual:docs/search" {
  const index: string;
  export default index;
}
