import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Link2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { browserSessionQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { connectKey } from "#/components/app/session/new-session";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { useAction } from "#/hooks/use-action";
import { isOpen, may } from "#/lib/browser-sessions";

type ConnectUrl = Schemas["ConnectUrl"];

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/connect")({
  loader: async ({ context, params }) => {
    const session = await context.queryClient.ensureQueryData(
      browserSessionQuery(params.org, params.project, params.sessionId),
    );
    if (session.kind === "ferridriver" || !isOpen(session)) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Session", "Connect") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: ConnectTab,
});

/** How each client connects to a CDP endpoint, the URL in place. */
function cdpSnippets(url: string): { value: string; label: string; code: string }[] {
  return [
    {
      value: "playwright",
      label: "Playwright",
      code: `import { chromium } from "playwright";

const browser = await chromium.connectOverCDP("${url}");
const page = browser.contexts()[0].pages()[0] ?? (await browser.contexts()[0].newPage());
await page.goto("https://example.com");`,
    },
    {
      value: "puppeteer",
      label: "Puppeteer",
      code: `import puppeteer from "puppeteer-core";

const browser = await puppeteer.connect({ browserWSEndpoint: "${url}" });
const [page] = await browser.pages();
await page.goto("https://example.com");`,
    },
    {
      value: "ferridriver",
      label: "ferridriver",
      code: `ferridriver test --connect "${url}"`,
    },
  ];
}

/** How an MCP client is pointed at the session's endpoint. */
function mcpSnippets(url: string): { value: string; label: string; code: string }[] {
  return [
    {
      value: "config",
      label: "MCP client",
      code: JSON.stringify({ mcpServers: { "ferricheck-session": { type: "http", url } } }, null, 2),
    },
    { value: "claude", label: "Claude Code", code: `claude mcp add --transport http ferricheck-session "${url}"` },
  ];
}

function ConnectTab() {
  const { org, project, sessionId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: session } = useSuspenseQuery(browserSessionQuery(org, project, sessionId));
  const minted = useQuery<ConnectUrl | null>({
    queryKey: connectKey(org, sessionId),
    queryFn: () => null,
    enabled: false,
    staleTime: Infinity,
  }).data;
  const mint = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/connect", {
          params: { path: { org, project, id: sessionId } },
          body: {},
        }),
      ),
    { onSuccess: (url) => queryClient.setQueryData(connectKey(org, sessionId), url) },
  );
  const fresh = minted && Date.parse(minted.expiresAt) > Date.now() ? minted : undefined;
  const snippets = fresh ? (session.kind === "cdp" ? cdpSnippets(fresh.url) : mcpSnippets(fresh.url)) : [];
  return (
    <>
      <PanelToolbar
        description={
          session.kind === "cdp"
            ? "A DevTools endpoint: Playwright, Puppeteer and ferridriver connect to it as to a browser of their own. The live view shows what they do."
            : "ferridriver's MCP server for this browser: an agent drives it with the browser tools. The live view shows what it does."
        }
      >
        {may(session, "connect") && (
          <Button size="sm" variant="outline" disabled={mint.isPending} onClick={() => mint.mutate(undefined)}>
            {mint.isPending ? <Spinner /> : <Link2 />} {fresh ? "New URL" : "Get a connect URL"}
          </Button>
        )}
      </PanelToolbar>
      {fresh ? (
        <div className="flex flex-col gap-4">
          <Panel className="flex flex-col gap-2 p-4">
            <CodeBlock code={fresh.url} label="Copy connect URL" wrap />
            <p className="type-meta text-muted-foreground">
              Valid until <Timestamp iso={fresh.expiresAt} absolute />, never past the session's end. It opens this
              session's endpoint and nothing else; keep it as you would a password.
            </p>
          </Panel>
          <Tabs defaultValue={snippets[0]?.value} className="gap-3">
            <TabsList variant="line" className="-mx-1">
              {snippets.map((snippet) => (
                <TabsTrigger key={snippet.value} value={snippet.value}>
                  {snippet.label}
                </TabsTrigger>
              ))}
            </TabsList>
            {snippets.map((snippet) => (
              <TabsContent key={snippet.value} value={snippet.value}>
                <CodeBlock
                  code={snippet.code}
                  label={`Copy ${snippet.label} snippet`}
                  language={
                    snippet.value === "config"
                      ? "json"
                      : snippet.value === "ferridriver" || snippet.value === "claude"
                        ? "text"
                        : "typescript"
                  }
                />
              </TabsContent>
            ))}
          </Tabs>
        </div>
      ) : (
        <Panel>
          <EmptyState
            variant="inline"
            title={minted ? "That connect URL has expired." : "The URL minted with the session was shown once."}
            description={
              may(session, "connect")
                ? "Get a fresh one; the old ones keep working until they expire."
                : "Only whoever started this session, or a project admin, can get one."
            }
          />
        </Panel>
      )}
    </>
  );
}
