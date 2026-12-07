import { createContext, useContext, useEffect, useState } from "react";
import type { ReactNode } from "react";
import { useParams } from "@tanstack/react-router";
import { CodeBlock } from "#/components/app/code-block";
import { DocsLink } from "#/components/app/docs-link";
import { Modal } from "#/components/app/dialog";
import { Label } from "#/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";

const Open = createContext<() => void>(() => {});

/** Opens the one Connect an agent dialog, from the Create menu, Find or an empty state. */
export function useConnectAgent() {
  return useContext(Open);
}

export function ConnectAgentProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <Open.Provider value={() => setOpen(true)}>
      {children}
      <ConnectAgentDialog open={open} onOpenChange={setOpen} />
    </Open.Provider>
  );
}

export type McpScopeChoice = "all" | "org" | "project";
export type McpToolsetProfile = "all" | "triage" | "authoring" | "ci";
export type McpAuthMode = "oauth" | "api-key";

export interface McpSetupOptions {
  org?: string;
  project?: string;
  scope?: McpScopeChoice;
  toolsets?: McpToolsetProfile;
  compact?: boolean;
  auth?: McpAuthMode;
}

type Setup = {
  key: string;
  label: string;
  intro: string;
  steps: { code: string; language?: "json" | "shell" }[];
  after: string;
};

const SIGN_IN = "It opens ferricheck in your browser, where you pick the organization and what it may do.";
const API_KEY_NOTE =
  "Create a scoped organization API key under Settings → API keys and replace fck_YOUR_API_KEY before pasting.";
const API_KEY_PLACEHOLDER = "fck_YOUR_API_KEY";

/** Builds the MCP endpoint URL for the chosen scope, toolset preset, and compact flag. */
export function buildMcpUrl(origin: string, options: McpSetupOptions = {}): string {
  const scope = options.scope ?? "all";
  let path = "/mcp";
  if (scope === "project" && options.org && options.project) {
    path = `/mcp/${options.org}/${options.project}`;
  } else if ((scope === "org" || scope === "project") && options.org) {
    path = `/mcp/${options.org}`;
  }
  const params = new URLSearchParams();
  if (options.toolsets && options.toolsets !== "all") {
    params.set("toolsets", options.toolsets);
  }
  if (options.compact) {
    params.set("compact", "true");
  }
  const query = params.toString();
  return query ? `${origin}${path}?${query}` : `${origin}${path}`;
}

/** How each common client adds the MCP endpoint, for an endpoint at `origin`. */
export function setups(origin: string, options: McpSetupOptions = {}): Setup[] {
  const url = buildMcpUrl(origin, options);
  const auth = options.auth ?? "oauth";
  const apiKey = auth === "api-key";
  const headers = { Authorization: `Bearer ${API_KEY_PLACEHOLDER}` };
  const after = apiKey ? API_KEY_NOTE : SIGN_IN;
  const json = (value: unknown) => JSON.stringify(value, null, 2);

  const claudeCommand = apiKey
    ? `claude mcp add --transport http --header "Authorization: Bearer ${API_KEY_PLACEHOLDER}" ferricheck "${url}"`
    : `claude mcp add --transport http ferricheck "${url}"`;

  const cursorServer = apiKey ? { url, headers } : { url };
  const httpServer = apiKey ? { type: "http", url, headers } : { type: "http", url };
  const windsurfServer = apiKey ? { serverUrl: url, headers } : { serverUrl: url };

  const codexCommand = apiKey
    ? `codex mcp add ferricheck --url "${url}" --bearer-token-env-var FERRICHECK_API_KEY`
    : `codex mcp add ferricheck --url "${url}"`;
  const codexToml = apiKey
    ? `[mcp_servers.ferricheck]\nurl = "${url}"\nbearer_token_env_var = "FERRICHECK_API_KEY"`
    : `[mcp_servers.ferricheck]\nurl = "${url}"`;

  return [
    {
      key: "claude-code",
      label: "Claude Code",
      intro: apiKey
        ? "Run this in a terminal to register the MCP server with an API key."
        : "Run this in a terminal, then start Claude Code and run /mcp to sign in.",
      steps: [{ code: claudeCommand, language: "shell" }],
      after,
    },
    {
      key: "cursor",
      label: "Cursor",
      intro:
        "Add this to ~/.cursor/mcp.json, or to .cursor/mcp.json in a project, then choose Connect beside ferricheck.",
      steps: [{ code: json({ mcpServers: { ferricheck: cursorServer } }), language: "json" }],
      after,
    },
    {
      key: "windsurf",
      label: "Windsurf",
      intro: "Add this to ~/.codeium/windsurf/mcp_config.json and refresh MCP servers in Cascade.",
      steps: [{ code: json({ mcpServers: { ferricheck: windsurfServer } }), language: "json" }],
      after,
    },
    {
      key: "antigravity",
      label: "Antigravity",
      intro: "Add this to ~/.gemini/antigravity/mcp_config.json and reload MCP servers.",
      steps: [{ code: json({ mcpServers: { ferricheck: windsurfServer } }), language: "json" }],
      after,
    },
    {
      key: "codex",
      label: "Codex",
      intro: apiKey
        ? "Export FERRICHECK_API_KEY and register the server with the Codex CLI, or add it to ~/.codex/config.toml."
        : "Register the server with the Codex CLI, or add it directly to ~/.codex/config.toml.",
      steps: [{ code: codexCommand, language: "shell" }, { code: codexToml }],
      after: apiKey ? "Set FERRICHECK_API_KEY in your environment to a scoped key from Settings → API keys." : SIGN_IN,
    },
    {
      key: "vscode",
      label: "VS Code",
      intro: "Run this in a terminal, or add the server to .vscode/mcp.json, then start it from the MCP view.",
      steps: [
        { code: `code --add-mcp '${JSON.stringify({ name: "ferricheck", ...httpServer })}'`, language: "shell" },
        { code: json({ servers: { ferricheck: httpServer } }), language: "json" },
      ],
      after,
    },
    {
      key: "cli",
      label: "ferricheck CLI",
      intro:
        "For an agent with a shell, and for you: install the CLI this server runs, then sign it in once, and every command acts as you. Over SSH or with no browser here, add --device to login and enter the code it shows on any device.",
      steps: [
        { code: `curl -fsSL ${origin}/install.sh | sh`, language: "shell" },
        { code: `ferricheck login --url ${origin}`, language: "shell" },
        { code: "ferricheck skills > FERRICHECK.md", language: "shell" },
      ],
      after:
        "The last command writes what an agent needs to drive ferricheck, starting with its first five minutes. The CLI shows in Connected agents as ferricheck CLI on this machine.",
    },
    {
      key: "other",
      label: "Other clients",
      intro: apiKey
        ? "Any MCP client that speaks streamable HTTP connects to this endpoint with a bearer API key."
        : "Any MCP client that speaks streamable HTTP and OAuth connects to this endpoint.",
      steps: [{ code: json({ mcpServers: { ferricheck: httpServer } }), language: "json" }],
      after: apiKey
        ? API_KEY_NOTE
        : `${SIGN_IN} A client without OAuth sends an API key as Authorization: Bearer instead.`,
    },
  ];
}

const TOOLSET_LABELS: Record<McpToolsetProfile, string> = {
  all: "All tools",
  triage: "Triage (checks, runs, incidents, sessions)",
  authoring: "Authoring (checks, runs, sessions, secrets)",
  ci: "CI (runs, suites, visual)",
};

export function ConnectAgentDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  // The server cannot know the address the browser used, and the dialog
  // only renders once opened in the browser.
  const origin = typeof window === "undefined" ? "https://ferricheck.example.com" : window.location.origin;
  const params = useParams({ strict: false }) as { org?: string; project?: string };
  const org = params.org;
  const project = params.project;

  const [scope, setScope] = useState<McpScopeChoice>(project ? "project" : org ? "org" : "all");
  const [toolsets, setToolsets] = useState<McpToolsetProfile>("all");
  const [compact, setCompact] = useState(true);
  const [auth, setAuth] = useState<McpAuthMode>("oauth");

  useEffect(() => {
    if (open) {
      setScope(project ? "project" : org ? "org" : "all");
    }
  }, [open, org, project]);

  const effectiveScope: McpScopeChoice =
    scope === "project" && (!org || !project) ? (org ? "org" : "all") : scope === "org" && !org ? "all" : scope;

  const all = setups(origin, {
    org,
    project,
    scope: effectiveScope,
    toolsets,
    compact,
    auth,
  });
  const [client, setClient] = useState(all[0]!.key);
  const isCli = client === "cli";

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      size="lg"
      title="Connect an agent"
      description={
        <>
          Give a coding agent ferricheck&rsquo;s tools. It acts as you, with the scopes you pick when it signs in, and
          appears under Connected agents in your account.{" "}
          <DocsLink to="/docs/get-started/with-an-agent">Quickstart with an agent</DocsLink>.
        </>
      }
    >
      <Tabs value={client} onValueChange={setClient}>
        <TabsList variant="line" className="w-full justify-start overflow-x-auto">
          {all.map((setup) => (
            <TabsTrigger key={setup.key} value={setup.key} className="shrink-0">
              {setup.label}
            </TabsTrigger>
          ))}
        </TabsList>
        {!isCli && (
          <div className="mt-4 grid gap-3 rounded-lg border bg-muted/30 p-3 sm:grid-cols-2">
            {org && (
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="mcp-scope" className="type-label text-muted-foreground">
                  Endpoint scope
                </Label>
                <Select value={effectiveScope} onValueChange={(value) => setScope(value as McpScopeChoice)}>
                  <SelectTrigger id="mcp-scope" size="sm">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="all">All orgs (/mcp)</SelectItem>
                    <SelectItem value="org">Current org (/mcp/{org})</SelectItem>
                    {project && (
                      <SelectItem value="project">
                        Current project (/mcp/{org}/{project})
                      </SelectItem>
                    )}
                  </SelectContent>
                </Select>
              </div>
            )}
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="mcp-toolsets" className="type-label text-muted-foreground">
                Toolset profile
              </Label>
              <Select value={toolsets} onValueChange={(value) => setToolsets(value as McpToolsetProfile)}>
                <SelectTrigger id="mcp-toolsets" size="sm">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {(Object.keys(TOOLSET_LABELS) as McpToolsetProfile[]).map((profile) => (
                    <SelectItem key={profile} value={profile}>
                      {TOOLSET_LABELS[profile]}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="mcp-auth" className="type-label text-muted-foreground">
                Authentication
              </Label>
              <Select value={auth} onValueChange={(value) => setAuth(value as McpAuthMode)}>
                <SelectTrigger id="mcp-auth" size="sm">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="oauth">OAuth (browser sign-in)</SelectItem>
                  <SelectItem value="api-key">API key (Bearer fck_…)</SelectItem>
                </SelectContent>
              </Select>
            </div>
            <div className="flex items-center justify-between gap-3 rounded-md border bg-background px-3 py-2 sm:self-end">
              <div className="flex flex-col">
                <Label htmlFor="mcp-compact" className="text-sm font-medium">
                  Compact schemas
                </Label>
                <span className="type-meta text-muted-foreground">Appends ?compact=true for lean context</span>
              </div>
              <Switch id="mcp-compact" checked={compact} onCheckedChange={setCompact} />
            </div>
          </div>
        )}
        {all.map((setup) => (
          <TabsContent key={setup.key} value={setup.key} className="mt-4 flex flex-col gap-3">
            <p className="type-prose text-muted-foreground">{setup.intro}</p>
            {setup.steps.map((step) => (
              <CodeBlock
                key={step.code}
                code={step.code}
                language={step.language}
                label={`Copy ${setup.label} setup`}
              />
            ))}
            <p className="type-prose text-muted-foreground">{setup.after}</p>
          </TabsContent>
        ))}
      </Tabs>
    </Modal>
  );
}
