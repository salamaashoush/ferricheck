import { readFileSync } from "node:fs";
import path from "node:path";
import { anchorOf } from "./markdoc";
import type {
  ApiOperation,
  ApiParameter,
  ApiSummary,
  Binary,
  CliArg,
  CliCommand,
  CliPage,
  CliSummary,
  McpTool,
  Schema,
  SearchDocument,
} from "./shared";
import { CLI_BINARY, CONNECTION_ENV, SERVER_BINARY, commandPath, markdownPath } from "./shared";

/** What `ferricheck reference cli` and `ferricheck-server reference cli` print. */
type CliReference = { global: CliArg[]; commands: CliCommand[] };

/** What `ferricheck-server reference mcp` prints, one per tool. */
type ToolReference = {
  name: string;
  description: string | null;
  readOnly: boolean;
  destructive: boolean;
  idempotent: boolean;
  inputSchema: Schema;
  route: string | null;
  scope: string | null;
};

type OpenApi = {
  paths: Record<string, Record<string, Record<string, unknown>>>;
  components: { schemas: Record<string, Schema> };
  tags?: { name: string }[];
};

/** A generated page: its data for the route, its Markdown, and what search and links know of it. */
export type Generated = {
  path: string;
  title: string;
  group: string;
  summary: string;
  module: string;
  data: unknown;
  markdown: string;
  anchors: string[];
  sections: SearchDocument[];
};

/** Doc comments are wrapped where the source wraps them; a reader's lines are not. */
export function prose(text: string | null | undefined): string {
  return (text ?? "")
    .split(/\n\s*\n/)
    .map((paragraph) => paragraph.replace(/\s*\n\s*/g, " ").trim())
    .filter(Boolean)
    .join("\n\n");
}

const TAG_TITLES: Record<string, string> = {
  auth: "Accounts and sign-in",
  organizations: "Organizations",
  projects: "Projects",
  checks: "Checks",
  runs: "Runs",
  incidents: "Incidents",
  alerting: "Alerting",
  reports: "Reports",
  maintenance: "Maintenance",
  variables: "Variables",
  "browser-files": "Browser files",
  environments: "Environments",
  locations: "Locations",
  "api-keys": "API keys",
  agents: "Agents",
  "status-pages": "Status pages",
  drafts: "AI drafts",
  sessions: "Browser sessions",
  slos: "SLOs",
  tunnels: "Tunnels",
  suites: "Suites",
  visual: "Visual comparisons",
  audit: "Audit log",
  sso: "Single sign-on",
  scim: "SCIM",
  jobs: "Jobs",
  editor: "Script editor",
};

const TAG_ACRONYMS: Record<string, string> = {
  slos: "SLOs",
  mcp: "MCP",
  api: "API",
  sso: "SSO",
  scim: "SCIM",
  dns: "DNS",
  ssl: "SSL",
  tcp: "TCP",
  llm: "LLM",
  siem: "SIEM",
};

export function tagTitle(tag: string): string {
  const mapped = TAG_TITLES[tag];
  if (mapped) return mapped;
  const words = tag.split("-").map((word, index) => {
    const acronym = TAG_ACRONYMS[word.toLowerCase()];
    if (acronym) return acronym;
    return index === 0 ? word.replace(/^./, (c) => c.toUpperCase()) : word;
  });
  return words.join(" ");
}

/** Every schema `value` names, and every one those name, by name. */
function referenced(value: unknown, schemas: Record<string, Schema>, into: Record<string, Schema>) {
  if (Array.isArray(value)) {
    for (const item of value) referenced(item, schemas, into);
    return;
  }
  if (!value || typeof value !== "object") return;
  const ref = (value as { $ref?: string }).$ref;
  if (ref) {
    const name = ref.split("/").at(-1)!;
    if (!into[name] && schemas[name]) {
      into[name] = schemas[name]!;
      referenced(schemas[name], schemas, into);
    }
  }
  for (const child of Object.values(value)) referenced(child, schemas, into);
}

/** Descriptions in a schema read as prose, recursively. */
function normalize<T>(value: T): T {
  if (Array.isArray(value)) return value.map(normalize) as T;
  if (!value || typeof value !== "object") return value;
  return Object.fromEntries(
    Object.entries(value).map(([key, child]) => [
      key,
      key === "description" && typeof child === "string" ? prose(child) : normalize(child),
    ]),
  ) as T;
}

function argMarkdown(arg: CliArg): string {
  const name = arg.long && arg.value ? `${arg.name} <${arg.value}>` : arg.name;
  const facts = [
    arg.short ? `\`-${arg.short}\`` : "",
    arg.required ? "Required." : "",
    arg.repeated ? "Repeatable." : "",
    arg.values.length ? `One of ${arg.values.map((v) => `\`${v.name}\``).join(", ")}.` : "",
    arg.default ? `Default \`${arg.default}\`.` : "",
    arg.env ? `Env \`${arg.env}\`.` : "",
  ].filter(Boolean);
  return `- \`${name}\`: ${[arg.help ?? "", ...facts].filter(Boolean).join(" ")}`;
}

/** The options a command lists on its own page: the CLI's connection options are listed once, on its index. */
function ownArgs(binary: Binary, command: CliCommand): CliArg[] {
  return binary.connection ? command.args.filter((arg) => !arg.env || !CONNECTION_ENV.includes(arg.env)) : command.args;
}

function commandMarkdown(binary: Binary, command: CliCommand, title: string, summary: string): string {
  const own = ownArgs(binary, command);
  const shared = command.args.length - own.length;
  return [
    `# ${title}`,
    "",
    summary,
    "",
    "```shell",
    command.usage,
    "```",
    "",
    ...(command.longAbout && prose(command.longAbout) !== summary ? [prose(command.longAbout), ""] : []),
    ...(own.length ? ["## Options", "", ...own.map(argMarkdown), ""] : []),
    ...(shared ? [`It also takes the connection options on [the CLI's page](${markdownPath("/docs/cli")}).`, ""] : []),
    ...(command.examples.length ? ["## Examples", "", "```shell", ...command.examples, "```", ""] : []),
    ...(command.subcommands.length
      ? [
          "## Commands",
          "",
          ...command.subcommands.map(
            (sub) =>
              `- [\`${binary.name} ${sub.path.join(" ")}\`](${markdownPath(commandPath(binary, sub))}): ${sub.about ?? ""}`,
          ),
          "",
        ]
      : []),
  ].join("\n");
}

function commandPages(binary: Binary, reference: CliReference): Generated[] {
  const pages: Generated[] = [];
  const visit = (command: CliCommand, parent?: CliCommand) => {
    const title = `${binary.name} ${command.path.join(" ")}`;
    const summary = command.about ?? "";
    const own = ownArgs(binary, command);
    const data: CliPage = {
      ...command,
      binary,
      longAbout: command.longAbout ? prose(command.longAbout) : null,
      args: own,
      connection: own.length < command.args.length,
      parent: parent && { path: parent.path, about: parent.about, operating: parent.operating },
      subcommands: command.subcommands.map((sub) => ({ ...sub, args: [], subcommands: [], examples: [] })),
    };
    const pagePath = commandPath(binary, command);
    pages.push({
      path: pagePath,
      title,
      group: binary.group,
      summary,
      module: `${binary.base.slice("/docs/".length)}/${command.path.join("/")}`,
      data,
      markdown: commandMarkdown(binary, command, title, summary),
      anchors: ["usage", "options", "examples", "commands"],
      sections: [
        {
          id: pagePath,
          path: pagePath,
          title,
          heading: "",
          group: binary.group,
          text: [summary, prose(command.longAbout), ...own.map((arg) => `${arg.name} ${arg.help ?? ""}`)].join(" "),
        },
      ],
    });
    for (const sub of command.subcommands) visit(sub, command);
  };
  for (const command of reference.commands) visit(command);
  return pages;
}

/** An operation's page slug: its title in words, unique in its tag. */
function operationSlugs(operations: { tag: string; title: string }[]): string[] {
  const seen = new Map<string, number>();
  return operations.map(({ tag, title }) => {
    const base = anchorOf(title);
    const key = `${tag}/${base}`;
    const count = seen.get(key) ?? 0;
    seen.set(key, count + 1);
    return count === 0 ? base : `${base}-${count + 1}`;
  });
}

function parameterMarkdown(parameter: ApiParameter): string {
  const facts = [
    parameter.required ? "Required." : "",
    parameter.schema?.type ? `\`${String(parameter.schema.type)}\`.` : "",
  ];
  return `- \`${parameter.name}\` (${parameter.in}): ${[prose(parameter.description), ...facts].filter(Boolean).join(" ")}`;
}

function operationMarkdown(operation: ApiOperation): string {
  return [
    `# ${operation.title}`,
    "",
    `\`${operation.method} ${operation.path}\``,
    "",
    ...(operation.description ? [operation.description, ""] : []),
    operation.scope
      ? `An API key needs the \`${operation.scope}\` scope.`
      : operation.public
        ? "Needs no credentials."
        : "Any API key of the organization may call it.",
    "",
    ...(operation.parameters.length ? ["## Parameters", "", ...operation.parameters.map(parameterMarkdown), ""] : []),
    ...(operation.body
      ? ["## Request body", "", "```json", JSON.stringify(operation.body.schema, null, 2), "```", ""]
      : []),
    "## Responses",
    "",
    ...operation.responses.map((response) => `- \`${response.status}\`: ${response.description || "Success."}`),
    "",
  ].join("\n");
}

function apiPages(doc: OpenApi): { pages: Generated[]; index: ApiSummary[] } {
  const found: (Omit<ApiOperation, "slug"> & { tag: string })[] = [];
  for (const [route, item] of Object.entries(doc.paths)) {
    for (const [method, raw] of Object.entries(item)) {
      const operation = raw as {
        tags?: string[];
        summary?: string;
        description?: string;
        operationId: string;
        parameters?: ApiParameter[];
        requestBody?: { content?: Record<string, { schema?: Schema }>; required?: boolean };
        responses?: Record<string, { description?: string; content?: Record<string, { schema?: Schema }> }>;
        security?: Record<string, string[]>[];
        "x-ferricheck-internal"?: boolean;
      };
      if (operation["x-ferricheck-internal"]) continue;
      const tag = operation.tags?.[0] ?? "other";
      const contentType = operation.requestBody?.content ? Object.keys(operation.requestBody.content)[0] : undefined;
      const scope = operation.security?.[0]?.api_key?.[0] ?? null;
      const parameters = (operation.parameters ?? []).filter((p) => p.in !== "header" || p.name === "Idempotency-Key");
      const responses = Object.entries(operation.responses ?? {}).map(([status, response]) => ({
        status,
        description: prose(response.description),
        contentType: response.content ? Object.keys(response.content)[0]! : null,
        schema: response.content ? (Object.values(response.content)[0]?.schema ?? null) : null,
      }));
      const defs: Record<string, Schema> = {};
      referenced([operation.requestBody, responses, parameters], doc.components.schemas, defs);
      found.push(
        normalize({
          id: operation.operationId,
          tag,
          tagTitle: tagTitle(tag),
          method: method.toUpperCase(),
          path: route,
          title: operation.summary ?? operation.operationId,
          description: prose(operation.description),
          scope,
          public: Boolean(operation.security?.length === 1 && Object.keys(operation.security[0]!).length === 0),
          parameters,
          body:
            operation.requestBody && contentType
              ? {
                  contentType,
                  required: Boolean(operation.requestBody.required),
                  schema: operation.requestBody.content![contentType]!.schema ?? {},
                }
              : null,
          responses,
          defs,
        }),
      );
    }
  }
  const order = (doc.tags ?? []).map((tag) => tag.name);
  found.sort((a, b) => {
    const tags =
      (order.indexOf(a.tag) === -1 ? 99 : order.indexOf(a.tag)) -
      (order.indexOf(b.tag) === -1 ? 99 : order.indexOf(b.tag));
    return tags || a.path.localeCompare(b.path) || a.method.localeCompare(b.method);
  });
  const slugs = operationSlugs(found);
  const operations: ApiOperation[] = found.map((operation, i) => ({ ...operation, slug: slugs[i]! }));
  const index: ApiSummary[] = operations.map(({ id, tag, tagTitle: group, slug, method, path: opPath, title }) => ({
    id,
    tag,
    tagTitle: group,
    slug,
    method,
    path: opPath,
    title,
  }));
  const pages = operations.map((operation) => {
    const pagePath = `/docs/api/${operation.tag}/${operation.slug}`;
    return {
      path: pagePath,
      title: operation.title,
      group: "API",
      summary: operation.description.split("\n\n")[0] || `${operation.method} ${operation.path}`,
      module: `api/${operation.tag}/${operation.slug}`,
      data: operation,
      markdown: operationMarkdown(operation),
      anchors: ["parameters", "request-body", "responses"],
      sections: [
        {
          id: pagePath,
          path: pagePath,
          title: operation.title,
          heading: "",
          group: `API / ${operation.tagTitle}`,
          text: `${operation.method} ${operation.path} ${operation.description}`,
        },
      ],
    };
  });
  return { pages, index };
}

function mcpPage(tools: ToolReference[], api: ApiSummary[]): Generated {
  const byRoute = new Map(api.map((op) => [`${op.method} ${op.path}`, op]));
  const data: McpTool[] = tools.map((tool) => {
    const operation = tool.route ? byRoute.get(tool.route) : undefined;
    const properties = (tool.inputSchema.properties ?? {}) as Record<string, Schema>;
    const required = (tool.inputSchema.required ?? []) as string[];
    return {
      name: tool.name,
      description: prose(tool.description),
      readOnly: tool.readOnly,
      destructive: tool.destructive,
      idempotent: tool.idempotent,
      scope: tool.scope,
      tag: operation?.tag ?? "other",
      tagTitle: operation ? operation.tagTitle : "Other",
      operation: operation ? `/docs/api/${operation.tag}/${operation.slug}` : null,
      arguments: Object.entries(properties).map(([name, schema]) => ({
        name,
        required: required.includes(name),
        type: Array.isArray(schema.type)
          ? schema.type.filter((t) => t !== "null").join(" or ")
          : String(schema.type ?? "object"),
        description: prose(schema.description as string | undefined),
      })),
    };
  });
  const markdown = [
    "# MCP tools",
    "",
    "Every tool the MCP server at `/mcp` offers, with the scope it needs and the API operation it calls.",
    "",
    ...data.flatMap((tool) => [
      `## ${tool.name}`,
      "",
      tool.description,
      "",
      tool.scope ? `Needs \`${tool.scope}\`.` : "Any agent may call it.",
      "",
      ...tool.arguments.map((arg) =>
        `- \`${arg.name}\`${arg.required ? " (required)" : ""}: ${arg.description}`.trimEnd(),
      ),
      "",
    ]),
  ].join("\n");
  return {
    path: "/docs/mcp",
    title: "MCP tools",
    group: "Reference",
    summary:
      "Every tool the MCP server offers: what it does, its arguments, the scope it needs and the API operation it calls.",
    module: "mcp",
    data,
    markdown,
    anchors: data.map((tool) => tool.name),
    sections: data.map((tool) => ({
      id: `/docs/mcp#${tool.name}`,
      path: `/docs/mcp#${tool.name}`,
      title: "MCP tools",
      heading: tool.name,
      group: "Reference",
      text: tool.description,
    })),
  };
}

function tomlPage(schema: Schema): Generated {
  const data = normalize(schema);
  const properties = (data.properties ?? {}) as Record<string, Schema>;
  const markdown = [
    "# ferricheck.toml",
    "",
    prose(schema.description as string),
    "",
    "## Keys",
    "",
    ...Object.entries(properties).map(
      ([name, value]) => `- \`${name}\`: ${prose(value.description as string | undefined)}`,
    ),
    "",
    "The full schema, as JSON Schema:",
    "",
    "```json",
    JSON.stringify(schema, null, 2),
    "```",
    "",
  ].join("\n");
  return {
    path: "/docs/reference/ferricheck-toml",
    title: "ferricheck.toml",
    group: "Reference",
    summary:
      "Every key of the file `ferricheck deploy` and `ferricheck test` read, generated from the deploy API's schema.",
    module: "toml",
    data,
    markdown,
    anchors: ["keys", ...Object.keys(properties).map((name) => `key-${name}`)],
    sections: Object.entries(properties).map(([name, value]) => ({
      id: `/docs/reference/ferricheck-toml#key-${name}`,
      path: `/docs/reference/ferricheck-toml#key-${name}`,
      title: "ferricheck.toml",
      heading: name,
      group: "Reference",
      text: prose(value.description as string | undefined),
    })),
  };
}

function commandLine(binary: Binary) {
  return (command: CliCommand) =>
    `- [\`${binary.name} ${command.path.join(" ")}\`](${markdownPath(commandPath(binary, command))}): ${command.about ?? ""}`;
}

function cliIndexPage(reference: CliReference): Generated {
  const line = commandLine(CLI_BINARY);
  const markdown = [
    "# CLI",
    "",
    "## Every command takes",
    "",
    ...reference.global.map(argMarkdown),
    "",
    "## Connection options",
    "",
    ...(reference.commands.find((c) => c.path[0] === "deploy")?.args ?? [])
      .filter((arg) => arg.env && CONNECTION_ENV.includes(arg.env))
      .map(argMarkdown),
    "",
    "## Driving ferricheck",
    "",
    ...reference.commands.filter((c) => !c.operating).map(line),
    "",
    "## Running ferricheck",
    "",
    ...reference.commands.filter((c) => c.operating).map(line),
    "",
  ].join("\n");
  return {
    path: "/docs/cli",
    title: "CLI",
    group: "Reference",
    summary: "Every command of the `ferricheck` CLI, with its options and examples.",
    module: "cli-index",
    data: null,
    markdown,
    anchors: ["global-options", "connection-options", "driving-ferricheck", "running-ferricheck"],
    sections: [],
  };
}

function serverIndexPage(reference: CliReference): Generated {
  const line = commandLine(SERVER_BINARY);
  const markdown = [
    "# ferricheck-server",
    "",
    "## Every command takes",
    "",
    ...reference.global.map(argMarkdown),
    "",
    "## Serving",
    "",
    ...reference.commands.filter((c) => c.operating).map(line),
    "",
    "## Administering",
    "",
    ...reference.commands.filter((c) => !c.operating).map(line),
    "",
  ].join("\n");
  return {
    path: "/docs/server",
    title: "ferricheck-server",
    group: "Reference",
    summary: "Every command of `ferricheck-server`, the control plane an operator runs, with its options and examples.",
    module: "server-index",
    data: null,
    markdown,
    anchors: ["global-options", "serving", "administering"],
    sections: [],
  };
}

function apiIndexPage(index: ApiSummary[]): Generated {
  const tags = [...new Set(index.map((op) => op.tag))];
  const markdown = [
    "# API",
    "",
    ...tags.flatMap((tag) => [
      `## ${tagTitle(tag)}`,
      "",
      ...index
        .filter((op) => op.tag === tag)
        .map((op) => `- [${op.title}](${markdownPath(`/docs/api/${op.tag}/${op.slug}`)}): \`${op.method} ${op.path}\``),
      "",
    ]),
  ].join("\n");
  return {
    path: "/docs/api",
    title: "API",
    group: "Reference",
    summary: "Every operation of the REST API under `/api/v1`, by area, with the scope each needs.",
    module: "api-index",
    data: null,
    markdown,
    anchors: tags,
    sections: [],
  };
}

export type References = {
  pages: Generated[];
  cli: CliReference;
  cliIndex: CliSummary[];
  server: CliReference;
  serverIndex: CliSummary[];
  api: ApiSummary[];
  tools: Set<string>;
  toolArguments: Set<string>;
};

/** Every command and subcommand, in the order the reference lists them. */
function commandIndex(reference: CliReference): CliSummary[] {
  const index: CliSummary[] = [];
  const walk = (commands: CliCommand[]) => {
    for (const command of commands) {
      index.push({ path: command.path, about: command.about, operating: command.operating });
      walk(command.subcommands);
    }
  };
  walk(reference.commands);
  return index;
}

/** Every generated page, read from the JSON `just reference` and `just openapi` write. */
export function buildReferences(root: string): References {
  const read = <T>(file: string): T => JSON.parse(readFileSync(path.join(root, file), "utf8")) as T;
  const cli = read<CliReference>("src/docs/reference/cli.json");
  const server = read<CliReference>("src/docs/reference/server.json");
  const tools = read<ToolReference[]>("src/docs/reference/mcp.json");
  const toml = read<Schema>("src/docs/reference/ferricheck-toml.json");
  const doc = read<OpenApi>("src/api/openapi.json");
  const api = apiPages(doc);
  return {
    pages: [
      cliIndexPage(cli),
      ...commandPages(CLI_BINARY, cli),
      serverIndexPage(server),
      ...commandPages(SERVER_BINARY, server),
      apiIndexPage(api.index),
      ...api.pages,
      mcpPage(tools, api.index),
      tomlPage(toml),
    ],
    cli,
    cliIndex: commandIndex(cli),
    server,
    serverIndex: commandIndex(server),
    api: api.index,
    tools: new Set(tools.map((tool) => tool.name)),
    toolArguments: new Set(tools.flatMap((tool) => Object.keys((tool.inputSchema.properties ?? {}) as object))),
  };
}
