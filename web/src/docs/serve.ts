import { generated, pages, summaries } from "virtual:docs";
import { buildAgentSetupMarkdown } from "#/docs/agent-setup";
import { DEFAULT_VALUES } from "#/docs/values";
import { fill, markdownPath } from "#/docs/shared";

/** Docs change only with a build, so a reader's browser and any cache keep a page five minutes. */
export const CACHE_CONTROL = "public, max-age=300, stale-while-revalidate=86400";

/** The public origin for generated docs/llms links: `FERRICHECK_PUBLIC_URL`, forwarded proxy headers, or `request.url`. */
function originFor(request: Request): string {
  const configured = process.env.FERRICHECK_PUBLIC_URL?.trim().replace(/\/+$/, "");
  if (configured) return configured;
  const url = new URL(request.url);
  const forwardedProto = request.headers.get("x-forwarded-proto")?.split(",")[0]?.trim();
  const forwardedHost = request.headers.get("x-forwarded-host")?.split(",")[0]?.trim();
  if (forwardedProto || forwardedHost) {
    const proto =
      forwardedProto && /^https?$/i.test(forwardedProto)
        ? forwardedProto.toLowerCase()
        : url.protocol.replace(/:$/, "");
    const host = forwardedHost || url.host;
    try {
      return new URL(`${proto}://${host}`).origin;
    } catch {
      return url.origin;
    }
  }
  return url.origin;
}

/** The values a page's Markdown is served with: this server's origin, the example organization and project. */
function valuesFor(request: Request) {
  return { ...DEFAULT_VALUES, origin: originFor(request) };
}

/** Whether `request` asks for Markdown: a `.md` path, or `Accept: text/markdown`. */
export function wantsMarkdown(request: Request): { path: string } | undefined {
  const { pathname } = new URL(request.url);
  if (pathname === markdownPath("/docs")) return { path: "/docs" };
  if (pathname.endsWith(".md")) return { path: pathname.slice(0, -3) };
  const accept = request.headers.get("accept") ?? "";
  return /(^|,)\s*text\/markdown/.test(accept) ? { path: pathname.replace(/\/$/, "") } : undefined;
}

function markdownResponse(body: string): Response {
  return new Response(body, {
    headers: {
      "content-type": "text/markdown; charset=utf-8",
      "cache-control": CACHE_CONTROL,
      vary: "accept",
    },
  });
}

/** A docs page as Markdown, or undefined when no page has that path. */
export async function markdownOf(path: string, request: Request): Promise<Response | undefined> {
  const load = generated[path] ?? pages[path];
  if (!load) return undefined;
  const { default: page } = await load();
  return markdownResponse(fill(page.markdown, valuesFor(request)));
}

/** `llms.txt`: every page with its summary, linking to its Markdown. */
export function llmsIndex(request: Request): Response {
  const origin = originFor(request);
  const groups = new Map<string, typeof summaries>();
  for (const summary of summaries.filter((entry) => entry.path !== "/docs"))
    groups.set(summary.group, [...(groups.get(summary.group) ?? []), summary]);
  const body = [
    "# ferricheck",
    "",
    "> Synthetic monitoring across 14 check kinds (HTTP, multistep API, heartbeat, browser, performance, accessibility, audit, heap, MCP, LLM, WebMCP, TCP, DNS, SSL), SLOs, change events, test suites, hosted browser sessions, incidents, on-call and status pages — driven from the web app, CLI, Terraform provider, REST API or MCP server.",
    "",
    `Every page is also Markdown at its path with \`.md\` appended. The MCP server is at ${origin}/mcp.`,
    "",
    ...[...groups].flatMap(([group, entries]) => [
      `## ${group}`,
      "",
      ...entries.map((entry) => `- [${entry.title}](${origin}${markdownPath(entry.path)}): ${entry.summary}`),
      "",
    ]),
  ].join("\n");
  return markdownResponse(body);
}

/** `llms-full.txt`: every page's Markdown, in sidebar order. */
export async function llmsFull(request: Request): Promise<Response> {
  const values = valuesFor(request);
  const bodies = await Promise.all(
    summaries.map(async (summary) => (await (generated[summary.path] ?? pages[summary.path])!()).default.markdown),
  );
  return markdownResponse(bodies.map((body) => fill(body, values)).join("\n---\n\n"));
}

/** `/agent-setup/prompt.md`: Markdown setup prompt for coding agents. */
export function agentSetupPrompt(request: Request): Response {
  const url = new URL(request.url);
  const org = url.searchParams.get("org") ?? undefined;
  const project = url.searchParams.get("project") ?? undefined;
  return markdownResponse(buildAgentSetupMarkdown(originFor(request), { org, project }));
}
