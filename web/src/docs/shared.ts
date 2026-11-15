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

/** A JSON Schema, as the API document and the deploy file's schema write them. */
export type Schema = { [key: string]: unknown; type?: string | string[]; description?: string; $ref?: string };

export type CliArg = {
  name: string;
  long: string | null;
  short: string | null;
  value: string | null;
  help: string | null;
  values: { name: string; help: string | null }[];
  default: string | null;
  env: string | null;
  required: boolean;
  repeated: boolean;
  positional: boolean;
};

export type CliSummary = { path: string[]; about: string | null; operating: boolean };

export type CliCommand = CliSummary & {
  longAbout: string | null;
  usage: string;
  args: CliArg[];
  examples: string[];
  subcommands: CliCommand[];
};

/**
 * A binary whose commands the docs reference one page each: the CLI people
 * install, and the operator's server. `connection` says whether its commands
 * take the connection options the CLI's page lists.
 */
export type Binary = { name: string; base: string; group: string; connection: boolean };

export const CLI_BINARY: Binary = { name: "ferricheck", base: "/docs/cli", group: "CLI", connection: true };
export const SERVER_BINARY: Binary = {
  name: "ferricheck-server",
  base: "/docs/server",
  group: "ferricheck-server",
  connection: false,
};

/** Where a command of `binary` has its page. */
export function commandPath(binary: Binary, command: Pick<CliSummary, "path">): string {
  return `${binary.base}/${command.path.join("/")}`;
}

/** A command's page: its binary, its own options, and whether it also takes the connection options. */
export type CliPage = CliCommand & { binary: Binary; parent?: CliSummary; connection: boolean };

export type ApiParameter = {
  name: string;
  in: "path" | "query" | "header";
  required?: boolean;
  description?: string;
  schema?: Schema;
};

export type ApiSummary = {
  id: string;
  tag: string;
  tagTitle: string;
  slug: string;
  method: string;
  path: string;
  title: string;
};

export type ApiOperation = ApiSummary & {
  description: string;
  scope: string | null;
  public: boolean;
  parameters: ApiParameter[];
  body: { contentType: string; required: boolean; schema: Schema } | null;
  responses: { status: string; description: string; contentType: string | null; schema: Schema | null }[];
  /** Every schema the operation names, by name, so its page needs nothing else. */
  defs: Record<string, Schema>;
};

export type McpTool = {
  name: string;
  description: string;
  readOnly: boolean;
  destructive: boolean;
  idempotent: boolean;
  scope: string | null;
  tag: string;
  tagTitle: string;
  /** The API operation's docs page. */
  operation: string | null;
  arguments: { name: string; required: boolean; type: string; description: string }[];
};

/** A page generated from the CLI, the API document or the MCP tools: its data is the route's to render. */
export type GeneratedPage = Pick<DocsPage, "path" | "title" | "group" | "summary" | "markdown"> & { data: unknown };

/** The options most commands share for reaching the control plane, listed once on the CLI's page. */
export const CONNECTION_ENV = [
  "FERRICHECK_URL",
  "FERRICHECK_API_KEY",
  "FERRICHECK_ORG",
  "FERRICHECK_OIDC_AUDIENCE",
  "FERRICHECK_TRUST_POLICY",
];

/** Where a link into the product goes: `/go/to`, which fills in the reader's organization and project. */
export function appHref(path: string): string {
  return `/go/to?path=${encodeURIComponent(path)}`;
}
