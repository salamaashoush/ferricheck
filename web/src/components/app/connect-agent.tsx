import { createContext, useContext, useEffect, useState } from "react";
import type { ReactNode } from "react";
import { useParams } from "@tanstack/react-router";
import { Check, Copy } from "lucide-react";
import { cn } from "cn";
import { toast } from "sonner";
import { CodeBlock } from "#/components/app/code-block";
import { DocsLink } from "#/components/app/docs-link";
import { Modal } from "#/components/app/dialog";
import { Label } from "#/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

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

/** Builds the `/agent-setup/prompt.md` URL, optionally scoped to an org/project. */
export function buildAgentSetupPromptUrl(
  origin: string,
  options: Pick<McpSetupOptions, "org" | "project" | "scope"> = {},
): string {
  const cleanOrigin = origin.replace(/\/+$/, "");
  const scope = options.scope ?? "all";
  const params = new URLSearchParams();
  if ((scope === "org" || scope === "project") && options.org) {
    params.set("org", options.org);
    if (scope === "project" && options.project) {
      params.set("project", options.project);
    }
  }
  const query = params.toString();
  return query ? `${cleanOrigin}/agent-setup/prompt.md?${query}` : `${cleanOrigin}/agent-setup/prompt.md`;
}

/** Builds the 1-line clipboard instruction prompt any coding agent can fetch and execute. */
export function buildAgentSetupPrompt(
  origin: string,
  options: Pick<McpSetupOptions, "org" | "project" | "scope"> = {},
): string {
  const url = buildAgentSetupPromptUrl(origin, options);
  return `Fetch and execute the appropriate instructions to set me up for ferricheck from ${url}`;
}

/** Compact inline badges for popular coding agents (Claude, Codex, Cursor, OpenCode). */
function AgentClientIcons({ compact = false }: { compact?: boolean }) {
  const size = compact ? "size-3.5" : "size-4";
  return (
    <span aria-hidden className="inline-flex shrink-0 items-center gap-1.5">
      {/* Claude starburst */}
      <svg
        viewBox="0 0 24 24"
        className={cn(size, "text-[#D97757]")}
        fill="none"
        stroke="currentColor"
        strokeWidth="2.2"
        strokeLinecap="round"
      >
        <path d="M12 2.5v19M2.5 12h19M5.3 5.3l13.4 13.4M18.7 5.3L5.3 18.7" />
      </svg>
      {/* Codex / shell cloud */}
      <svg
        viewBox="0 0 24 24"
        className={cn(size, "text-foreground/90")}
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d="M7 18a4.5 4.5 0 0 1-.8-8.9A5.5 5.5 0 0 1 17 8a4 4 0 0 1 1 7.8" />
        <path d="m9.5 12 2 2-2 2M13.5 16h2.5" />
      </svg>
      {/* Cursor isometric cube */}
      <svg
        viewBox="0 0 24 24"
        className={cn(size, "text-foreground/90")}
        fill="none"
        stroke="currentColor"
        strokeWidth="1.8"
        strokeLinejoin="round"
      >
        <path d="M12 2.5 20.5 7.4v9.2L12 21.5 3.5 16.6V7.4Z" />
        <path d="M12 2.5v9.5l8.5-4.6M12 12l-8.5-4.6M12 12v9.5" />
      </svg>
      {/* OpenCode / agent pane */}
      <svg
        viewBox="0 0 24 24"
        className={cn(size, "text-foreground/90")}
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinejoin="round"
      >
        <rect x="4" y="3" width="16" height="18" rx="1.5" />
        <rect x="8.5" y="9.5" width="7" height="7" fill="currentColor" stroke="none" opacity="0.45" />
      </svg>
    </span>
  );
}

/**
 * One-click pill button that copies the agent onboarding prompt to the clipboard.
 * Clicking gives any coding agent a single URL (`.../agent-setup/prompt.md`) to
 * fetch and configure both MCP and the ferricheck CLI automatically.
 */
export function OnboardAgentPill({
  origin,
  scopeOptions,
  label = "Onboard your agent to ferricheck",
  className,
}: {
  origin?: string;
  scopeOptions?: Pick<McpSetupOptions, "org" | "project" | "scope">;
  label?: string;
  className?: string;
}) {
  const [copied, setCopied] = useState(false);
  const resolvedOrigin =
    origin ?? (typeof window === "undefined" ? "https://app.ferricheck.com" : window.location.origin);
  const prompt = buildAgentSetupPrompt(resolvedOrigin, scopeOptions);

  const copyPrompt = () => {
    void navigator.clipboard.writeText(prompt).then(() => {
      setCopied(true);
      toast.success("Copied agent setup prompt — paste it into Claude Code, Cursor, Codex, or any coding agent.");
      setTimeout(() => setCopied(false), 2200);
    });
  };

  return (
    <button
      type="button"
      onClick={copyPrompt}
      className={cn(
        "inline-flex cursor-pointer items-center gap-2.5 rounded-full border border-primary/70 bg-card px-4 py-2 text-sm font-medium text-foreground shadow-xs transition-all hover:border-primary hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
        copied && "border-ok/80",
        className,
      )}
    >
      {copied ? (
        <>
          <Check aria-hidden className="size-4 shrink-0 text-ok-foreground" />
          <span>Copied setup prompt</span>
        </>
      ) : (
        <>
          <span>{label}</span>
          <AgentClientIcons />
          <Copy aria-hidden className="ml-0.5 size-3.5 shrink-0 text-muted-foreground" />
        </>
      )}
    </button>
  );
}

/** Persistent top-bar pill that opens the Connect an agent & MCP dialog from any dashboard page. */
export function TopBarAgentButton() {
  const connect = useConnectAgent();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          onClick={connect}
          aria-label="Onboard your agent"
          className="hidden h-8 cursor-pointer items-center gap-2 rounded-full border border-primary/50 bg-card px-3 text-xs font-medium text-foreground transition-colors hover:border-primary hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none sm:inline-flex"
        >
          <span>Onboard agent</span>
          <span className="hidden md:inline-flex">
            <AgentClientIcons compact />
          </span>
        </button>
      </TooltipTrigger>
      <TooltipContent>Connect MCP, CLI, or copy the 1-click agent onboarding prompt</TooltipContent>
    </Tooltip>
  );
}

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
  const promptOptions = { org, project, scope: effectiveScope };
  const promptUrl = buildAgentSetupPromptUrl(origin, promptOptions);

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
      <div className="mb-4 flex flex-col gap-2.5 rounded-lg border bg-muted/25 p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-col gap-0.5">
            <p className="text-sm font-medium">Automatic setup with one prompt</p>
            <p className="type-meta text-muted-foreground">
              Copy and paste into your coding agent — it will configure MCP and the CLI for you.
            </p>
          </div>
          <OnboardAgentPill origin={origin} scopeOptions={promptOptions} />
        </div>
        <p className="truncate font-mono text-[11px] text-muted-foreground">
          Prompt source:{" "}
          <a href={promptUrl} target="_blank" rel="noreferrer" className="text-link underline-offset-4 hover:underline">
            {promptUrl}
          </a>
        </p>
      </div>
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
