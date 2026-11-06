import type { RenderableTreeNode, Tag } from "@markdoc/markdoc";

/** A heading of a page, for its "On this page" index and links to it. */
export type Heading = { id: string; label: string; level: number };

/** A page as its route renders it: one module per page, loaded when opened. */
export type DocsPage = {
  path: string;
  title: string;
  group: string;
  summary: string;
  headings: Heading[];
  tree: RenderableTreeNode;
  markdown: string;
};

export type DocsSummary = Pick<DocsPage, "path" | "title" | "group" | "summary">;

/** One search hit: a page, or one of its `##` sections. */
export type SearchDocument = {
  id: string;
  path: string;
  title: string;
  heading: string;
  group: string;
  text: string;
};

/** How the build indexes the docs and the browser reads the index back; both must agree. */
export const SEARCH_OPTIONS = {
  fields: ["title", "heading", "text"],
  storeFields: ["path", "title", "heading", "group"],
  searchOptions: { boost: { title: 4, heading: 2 }, prefix: true, fuzzy: 0.2 },
};

/** Where a reader's value goes in a page's Markdown, filled when it is served. */
export function sentinel(name: string): string {
  return `\u27e6${name}\u27e7`;
}

/** `text` with each reader's value in place of its sentinel. */
export function fill(text: string, values: Record<string, string>): string {
  return text.replace(/\u27e6([a-z]+)\u27e7/g, (whole, name: string) => values[name] ?? whole);
}

/** Whether `node` is a tag of the render tree rather than text or a value. */
export function isTag(node: RenderableTreeNode): node is Tag {
  return typeof node === "object" && node !== null && (node as { $$mdtype?: string }).$$mdtype === "Tag";
}

/** The text of a render tree node and everything under it. */
export function textOf(node: RenderableTreeNode): string {
  if (typeof node === "string") return node;
  return isTag(node) ? node.children.map(textOf).join("") : "";
}

/** Where a page's Markdown is: its path with `.md`, and the home's at `/docs/index.md`. */
export function markdownPath(path: string): string {
  return path === "/docs" ? "/docs/index.md" : `${path}.md`;
}
