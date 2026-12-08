import { existsSync, readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import Markdoc from "@markdoc/markdoc";
import type { Node, RenderableTreeNode, ValidateError } from "@markdoc/markdoc";
import MiniSearch from "minisearch";
import type { Plugin } from "vite";
import { config } from "./markdoc";
import { buildReferences } from "./references";
import type { References } from "./references";
import { docsEntries } from "./nav";
import type { DocsEntry } from "./nav";
import { CONNECTION_ENV, SEARCH_OPTIONS, appHref, isTag, sentinel, textOf } from "./shared";
import type { DocsPage, DocsSummary, Heading, SearchDocument } from "./shared";

const INDEX = "virtual:docs";
const PAGE = "virtual:docs/page/";
const SEARCH = "virtual:docs/search";
const GENERATED = "virtual:docs/generated/";

/** A page compiled from its file, with where each problem in it is. */
type Compiled = DocsPage & {
  file: string;
  apps: { path: string; line?: number }[];
  links: { href: string; line?: number }[];
  code: { text: string; line?: number }[];
  sections: SearchDocument[];
};

class DocsError extends Error {}

/** What the docs serve beside their pages, which a page may link to. */
const FILES = ["/docs/llms.txt", "/docs/llms-full.txt"];

/** The docs' home, written like any page but at `/docs` and in no group. */
const LANDING: DocsEntry = { path: "/docs", title: "Docs", group: "", groupTitle: "Docs", file: "index.md" };

function frontMatter(raw: string | undefined, file: string): Record<string, string> {
  const fields: Record<string, string> = {};
  for (const line of (raw ?? "").split("\n")) {
    if (!line.trim()) continue;
    const match = /^([a-z]+):\s*(.+)$/.exec(line);
    if (!match) throw new DocsError(`${file}: front matter line "${line}" is not "key: value"`);
    fields[match[1]!] = match[2]!.trim();
  }
  return fields;
}

/** Each heading made unique on its page, as `Heading` tags carry them. */
function headingsOf(tree: RenderableTreeNode): Heading[] {
  const seen = new Map<string, number>();
  const headings: Heading[] = [];
  const visit = (node: RenderableTreeNode) => {
    if (!isTag(node)) return;
    if (node.name === "Heading") {
      const base = String(node.attributes.id);
      const count = seen.get(base) ?? 0;
      seen.set(base, count + 1);
      const id = count === 0 ? base : `${base}-${count + 1}`;
      node.attributes.id = id;
      headings.push({ id, label: node.children.map(textOf).join(""), level: Number(node.attributes.level) });
    }
    node.children.forEach(visit);
  };
  visit(tree);
  return headings;
}

/** The page's text split at its `##` headings, one search document each. */
function sectionsOf(tree: RenderableTreeNode, entry: DocsEntry, summary: string): SearchDocument[] {
  const sections: SearchDocument[] = [
    { id: entry.path, path: entry.path, title: entry.title, heading: "", group: entry.groupTitle, text: summary },
  ];
  const visit = (node: RenderableTreeNode) => {
    if (typeof node === "string") {
      sections[sections.length - 1]!.text += ` ${node}`;
      return;
    }
    if (!isTag(node)) return;
    if (node.name === "Heading" && Number(node.attributes.level) === 2) {
      const heading = node.children.map(textOf).join("");
      const id = `${entry.path}#${String(node.attributes.id)}`;
      sections.push({ id, path: id, title: entry.title, heading, group: entry.groupTitle, text: "" });
      return;
    }
    if (node.name === "Var") {
      sections[sections.length - 1]!.text += ` ${sentinel(String(node.attributes.primary))}`;
      return;
    }
    node.children.forEach(visit);
  };
  visit(tree);
  return sections.map((section) => ({ ...section, text: section.text.replace(/\s+/g, " ").trim() }));
}

/**
 * The page as plain Markdown, for agents and Copy page: tags become what
 * Markdown has (a callout a quote, each tab a bold label over its content),
 * and a reader's value the sentinel the server fills from the request.
 */
function markdownOf(ast: Node, entry: DocsEntry, summary: string): string {
  const { Ast } = Markdoc;
  const VAR = /\{%\s*var\s+"([a-z]+)"\s*\/%\}/g;
  const rewrite = (node: Node): Node[] => {
    if (node.type === "fence") {
      node.attributes.content = String(node.attributes.content).replace(VAR, (_, name: string) => sentinel(name));
      node.children = [];
      return [node];
    }
    node.children = node.children.flatMap(rewrite);
    if (node.type !== "tag") return [node];
    switch (node.tag) {
      case "var":
        return [new Ast.Node("text", { content: sentinel(String(node.attributes.primary)) })];
      case "callout":
        return [new Ast.Node("blockquote", {}, node.children)];
      case "app":
        return [
          new Ast.Node(
            "link",
            { href: `${sentinel("origin")}${appHref(String(node.attributes.path))}` },
            node.children.flatMap((child) =>
              child.type === "paragraph" || child.type === "inline" ? child.children : [child],
            ),
          ),
        ];
      case "tabs":
        return node.children;
      case "tab": {
        const label = new Ast.Node("paragraph", {}, [
          new Ast.Node("inline", {}, [
            new Ast.Node("strong", {}, [new Ast.Node("text", { content: String(node.attributes.label) })]),
          ]),
        ]);
        return [label, ...node.children];
      }
      default:
        return node.children;
    }
  };
  const body = new Ast.Node("document", {}, ast.children.flatMap(rewrite));
  return `# ${entry.title}\n\n${summary}\n\n${Markdoc.format(body).trim()}\n`;
}

/** Every inline code span and every line of a shell fence, where the page names commands and tools. */
function codeOf(ast: Node): { text: string; line?: number }[] {
  const code: { text: string; line?: number }[] = [];
  for (const node of ast.walk()) {
    if (node.type === "code") code.push({ text: String(node.attributes.content), line: node.lines[0] });
    if (node.type === "fence" && ["shell", "sh", "bash"].includes(String(node.attributes.language))) {
      String(node.attributes.content)
        .split("\n")
        .forEach((text, i) =>
          code.push({ text, line: node.lines[0] === undefined ? undefined : node.lines[0] + 1 + i }),
        );
    }
  }
  return code;
}

/**
 * What a page says of the binaries and the MCP server, checked against what
 * they are, as `skills.rs` checks its own prose: a `ferricheck` or
 * `ferricheck-server` command line names one of that binary's commands and
 * its flags, and a name shaped like a tool's a tool or a tool argument.
 */
function checkCode(page: Compiled, references: References): string[] {
  const problems: string[] = [];
  const at = (line?: number) => (line === undefined ? page.file : `${page.file}:${line + 1}`);
  const binaries = [
    { name: "ferricheck", reference: references.cli },
    { name: "ferricheck-server", reference: references.server },
  ];
  // A snake_case name starting as a tool does (list_, create_, wait_) is
  // read as one; an error code such as insufficient_scope is not.
  const verbs = new Set([...references.tools].map((tool) => tool.split("_")[0]!));
  for (const { text, line } of page.code) {
    const command = text.trim().replace(/^\$\s+/, "");
    const binary = binaries.find(({ name }) => command.startsWith(`${name} `));
    if (binary) {
      const global = new Set(binary.reference.global.flatMap((arg) => (arg.long ? [`--${arg.long}`] : [])));
      const words = command.split(/\s+/).slice(1);
      let commands = binary.reference.commands;
      let found: (typeof commands)[number] | undefined;
      for (const word of words) {
        const next = commands.find((candidate) => candidate.path.at(-1) === word);
        if (!next) break;
        found = next;
        commands = next.subcommands;
      }
      if (!found) {
        problems.push(`${at(line)}: \`${command}\` names no command`);
        continue;
      }
      const flags = new Set(found.args.flatMap((arg) => (arg.long ? [`--${arg.long}`] : [])));
      for (const word of words.filter((w) => w.startsWith("--"))) {
        const flag = word.split("=")[0]!;
        if (!flags.has(flag) && !global.has(flag)) {
          problems.push(`${at(line)}: \`${binary.name} ${found.path.join(" ")}\` has no ${flag}`);
        }
      }
    } else if (
      /^[a-z]+(_[a-z0-9]+)+$/.test(text) &&
      verbs.has(text.split("_")[0]!) &&
      !references.tools.has(text) &&
      !references.toolArguments.has(text)
    ) {
      problems.push(`${at(line)}: \`${text}\` is neither an MCP tool nor a tool's argument`);
    }
  }
  return problems;
}

function appsOf(ast: Node): { path: string; line?: number }[] {
  const apps: { path: string; line?: number }[] = [];
  for (const node of ast.walk()) {
    if (node.type === "tag" && node.tag === "app")
      apps.push({ path: String(node.attributes.path), line: node.lines[0] });
  }
  return apps;
}

/** Every page path of the app, as the route tree names them (`/$org/$project/checks/new`). */
function appRoutes(web: string): Set<string> {
  const tree = readFileSync(path.join(web, "src/routeTree.gen.ts"), "utf8");
  return new Set([...tree.matchAll(/fullPath: '([^']+)'/g)].map((match) => match[1]!.replace(/\/$/, "") || "/"));
}

function linksOf(ast: Node): { href: string; line?: number }[] {
  const links: { href: string; line?: number }[] = [];
  for (const node of ast.walk()) {
    if (node.type === "link") links.push({ href: String(node.attributes.href), line: node.lines[0] });
  }
  return links;
}

function describe(file: string, error: ValidateError): string {
  const line = error.lines[0] === undefined ? "" : `:${error.lines[0] + 1}`;
  return `${file}${line}: ${error.error.message}`;
}

function compile(root: string, entry: DocsEntry): Compiled {
  const file = path.join("src/docs/content", entry.file!);
  const source = readFileSync(path.join(root, entry.file!), "utf8");
  const ast = Markdoc.parse(source);
  const fields = frontMatter(ast.attributes.frontmatter as string | undefined, file);
  if (!fields.summary) throw new DocsError(`${file}: front matter needs a summary`);
  const problems = Markdoc.validate(ast, config).filter((error) => error.error.level !== "debug");
  if (problems.length > 0) throw new DocsError(problems.map((error) => describe(file, error)).join("\n"));
  const tree = Markdoc.transform(ast, config);
  const headings = headingsOf(tree);
  // Read before the Markdown copy is made, which rewrites the tree in place.
  const links = linksOf(ast);
  const apps = appsOf(ast);
  const code = codeOf(ast);
  return {
    file,
    path: entry.path,
    title: entry.title,
    group: entry.groupTitle,
    summary: fields.summary,
    headings,
    tree,
    markdown: markdownOf(ast, entry, fields.summary),
    links,
    apps,
    code,
    sections: sectionsOf(tree, entry, fields.summary),
  };
}

/** Every `.md` under `dir`, relative to it. */
function contentFiles(dir: string, prefix = ""): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory()
      ? contentFiles(path.join(dir, entry.name), `${prefix}${entry.name}/`)
      : entry.name.endsWith(".md")
        ? [`${prefix}${entry.name}`]
        : [],
  );
}

/** Every page compiled and every link between them checked, or the build fails naming each problem. */
export function buildDocs(root: string, web: string): { pages: Compiled[]; references: References } {
  const references = buildReferences(web);
  const entries: DocsEntry[] = [LANDING, ...docsEntries()];
  const declared = new Set(entries.flatMap((entry) => (entry.file ? [entry.file] : [])));
  const problems: string[] = [];
  for (const file of contentFiles(root)) {
    if (!declared.has(file)) problems.push(`src/docs/content/${file}: no entry in src/docs/nav.ts`);
  }
  const pages: Compiled[] = [];
  for (const entry of entries) {
    if (!entry.file) continue;
    if (!existsSync(path.join(root, entry.file))) {
      problems.push(`src/docs/nav.ts: ${entry.path} names src/docs/content/${entry.file}, which does not exist`);
      continue;
    }
    try {
      pages.push(compile(root, entry));
    } catch (error) {
      if (!(error instanceof DocsError)) throw error;
      problems.push(error.message);
    }
  }
  const anchors = new Map<string, Set<string>>(
    pages.map((page) => [page.path, new Set(page.headings.map((h) => h.id))]),
  );
  for (const entry of entries) if (!anchors.has(entry.path)) anchors.set(entry.path, new Set());
  for (const page of references.pages) {
    const known = anchors.get(page.path) ?? new Set<string>();
    for (const anchor of page.anchors) known.add(anchor);
    anchors.set(page.path, known);
  }
  for (const group of new Set(references.api.map((op) => op.tag))) anchors.get("/docs/api")?.add(group);
  for (const file of FILES) anchors.set(file, new Set());
  const routes = appRoutes(web);
  for (const page of pages) {
    problems.push(...checkCode(page, references));
    for (const app of page.apps) {
      const route = app.path.split(/[?#]/)[0]!.replaceAll("[org]", "$org").replaceAll("[project]", "$project");
      if (!routes.has(route.replace(/\/$/, "") || "/")) {
        problems.push(
          `${app.line === undefined ? page.file : `${page.file}:${app.line + 1}`}: ${app.path} is no page of the app`,
        );
      }
    }
    for (const link of page.links) {
      const at = link.line === undefined ? page.file : `${page.file}:${link.line + 1}`;
      if (/^(https?:|mailto:)/.test(link.href)) continue;
      const [target, anchor] = link.href.startsWith("#") ? [page.path, link.href.slice(1)] : link.href.split("#");
      if (!target!.startsWith("/docs")) {
        problems.push(`${at}: link ${link.href} is neither a docs page nor an absolute URL`);
      } else if (!anchors.has(target!)) {
        problems.push(`${at}: link ${link.href} names no page`);
      } else if (anchor && !anchors.get(target!)!.has(anchor)) {
        problems.push(`${at}: link ${link.href} names no heading on ${target}`);
      }
    }
  }
  if (problems.length > 0) throw new DocsError(`The docs have ${problems.length} problem(s):\n${problems.join("\n")}`);
  // A reference's written introduction and its generated part are one page
  // to a reader of its Markdown: the introduction, then the reference.
  for (const generated of references.pages) {
    const intro = pages.find((page) => page.path === generated.path);
    if (!intro) continue;
    generated.title = intro.title;
    generated.summary = intro.summary;
    generated.markdown = `${intro.markdown.trimEnd()}\n\n${generated.markdown.replace(/^# .*\n+/, "")}`;
  }
  return { pages, references };
}

/**
 * Compiles `src/docs/content` into one module per page, an index of them
 * and a search index, and fails the build (or shows the error overlay in
 * development) on any problem in any page.
 */
export function docs(): Plugin {
  let root = "";
  let web = "";
  let built: { pages: Compiled[]; references: References } | undefined;
  const loadDocs = () => (built ??= buildDocs(root, web));
  return {
    name: "ferricheck-docs",
    configResolved(resolved) {
      web = resolved.root;
      root = path.join(web, "src/docs/content");
    },
    buildStart() {
      built = undefined;
      try {
        loadDocs();
      } catch (error) {
        if (error instanceof DocsError) this.error(error.message);
        throw error;
      }
    },
    resolveId(id) {
      return id === INDEX || id === SEARCH || id.startsWith(PAGE) || id.startsWith(GENERATED) ? `\0${id}` : undefined;
    },
    load(id) {
      if (!id.startsWith("\0virtual:docs")) return undefined;
      const { pages: all, references } = loadDocs();
      const name = id.slice(1);
      if (name === INDEX) {
        const written = all.filter((page) => !references.pages.some((generated) => generated.path === page.path));
        const summaries: DocsSummary[] = [...written, ...references.pages].map(
          ({ path: pagePath, title, group, summary }) => ({
            path: pagePath,
            title,
            group,
            summary,
          }),
        );
        const loaders = all
          .map((page) => `  ${JSON.stringify(page.path)}: () => import(${JSON.stringify(`${PAGE}${page.path}`)}),`)
          .join("\n");
        const generated = references.pages
          .map(
            (page) => `  ${JSON.stringify(page.path)}: () => import(${JSON.stringify(`${GENERATED}${page.module}`)}),`,
          )
          .join("\n");
        return [
          `export const summaries = ${JSON.stringify(summaries)};`,
          `export const pages = {\n${loaders}\n};`,
          `export const generated = {\n${generated}\n};`,
          `export const cli = ${JSON.stringify({
            global: references.cli.global,
            connection: (references.cli.commands.find((c) => c.path[0] === "deploy")?.args ?? []).filter(
              (arg) => arg.env && CONNECTION_ENV.includes(arg.env),
            ),
            commands: references.cliIndex,
          })};`,
          `export const server = ${JSON.stringify({
            global: references.server.global,
            commands: references.serverIndex,
          })};`,
          `export const api = ${JSON.stringify(references.api)};`,
          "",
        ].join("\n");
      }
      if (name === SEARCH) {
        const search = new MiniSearch<SearchDocument>(SEARCH_OPTIONS);
        search.addAll([...all.flatMap((page) => page.sections), ...references.pages.flatMap((page) => page.sections)]);
        return `export default ${JSON.stringify(JSON.stringify(search))};\n`;
      }
      if (name.startsWith(GENERATED)) {
        const page = references.pages.find((candidate) => `${GENERATED}${candidate.module}` === name);
        if (!page) return undefined;
        const { path: pagePath, title, group, summary, markdown, data } = page;
        return `export default ${JSON.stringify({ path: pagePath, title, group, summary, markdown, data })};\n`;
      }
      const page = all.find((candidate) => `${PAGE}${candidate.path}` === name);
      if (!page) return undefined;
      const { path: pagePath, title, group, summary, headings, tree, markdown } = page;
      const module: DocsPage = { path: pagePath, title, group, summary, headings, tree, markdown };
      return `export default ${JSON.stringify(module)};\n`;
    },
    hotUpdate({ file }) {
      const generated = [path.join(web, "src/docs/reference"), path.join(web, "src/api/openapi.json")];
      if (!file.startsWith(root) && !generated.some((input) => file.startsWith(input))) return undefined;
      built = undefined;
      const graph = this.environment.moduleGraph;
      for (const module of graph.idToModuleMap.values()) {
        if (module.id?.startsWith("\0virtual:docs")) graph.invalidateModule(module);
      }
      this.environment.hot.send({ type: "full-reload" });
      return [];
    },
  };
}
