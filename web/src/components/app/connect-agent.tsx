import { createContext, useContext, useState } from "react";
import type { ReactNode } from "react";
import { CodeBlock } from "#/components/app/code-block";
import { DocsLink } from "#/components/app/docs-link";
import { Modal } from "#/components/app/dialog";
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

type Setup = { key: string; label: string; intro: string; steps: { code: string; language?: "json" }[]; after: string };

const SIGN_IN = "It opens ferricheck in your browser, where you pick the organization and what it may do.";

/** How each common client adds the MCP endpoint, for an endpoint at `url`. */
export function setups(origin: string): Setup[] {
  const url = `${origin}/mcp`;
  const json = (value: unknown) => JSON.stringify(value, null, 2);
  return [
    {
      key: "claude-code",
      label: "Claude Code",
      intro: "Run this in a terminal, then start Claude Code and run /mcp to sign in.",
      steps: [{ code: `claude mcp add --transport http ferricheck ${url}` }],
      after: SIGN_IN,
    },
    {
      key: "cursor",
      label: "Cursor",
      intro:
        "Add this to ~/.cursor/mcp.json, or to .cursor/mcp.json in a project, then choose Connect beside ferricheck.",
      steps: [{ code: json({ mcpServers: { ferricheck: { url } } }), language: "json" }],
      after: SIGN_IN,
    },
    {
      key: "vscode",
      label: "VS Code",
      intro: "Run this in a terminal, or add the server to .vscode/mcp.json, then start it from the MCP view.",
      steps: [
        { code: `code --add-mcp '${JSON.stringify({ name: "ferricheck", type: "http", url })}'` },
        { code: json({ servers: { ferricheck: { type: "http", url } } }), language: "json" },
      ],
      after: SIGN_IN,
    },
    {
      key: "cli",
      label: "ferricheck CLI",
      intro:
        "For an agent with a shell, and for you: install the CLI this server runs, then sign it in once, and every command acts as you. Over SSH or with no browser here, add --device to login and enter the code it shows on any device.",
      steps: [
        { code: `curl -fsSL ${origin}/install.sh | sh` },
        { code: `ferricheck login --url ${origin}` },
        { code: "ferricheck skills > FERRICHECK.md" },
      ],
      after:
        "The last command writes what an agent needs to drive ferricheck, starting with its first five minutes. The CLI shows in Connected agents as ferricheck CLI on this machine.",
    },
    {
      key: "other",
      label: "Other clients",
      intro: "Any MCP client that speaks streamable HTTP and OAuth connects to this endpoint.",
      steps: [{ code: json({ mcpServers: { ferricheck: { type: "http", url } } }), language: "json" }],
      after: `${SIGN_IN} A client without OAuth sends an API key as Authorization: Bearer instead.`,
    },
  ];
}

export function ConnectAgentDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  // The server cannot know the address the browser used, and the dialog
  // only renders once opened in the browser.
  const origin = typeof window === "undefined" ? "https://ferricheck.example.com" : window.location.origin;
  const all = setups(origin);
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
      <Tabs defaultValue={all[0]!.key}>
        <TabsList variant="line" className="-mx-1">
          {all.map((setup) => (
            <TabsTrigger key={setup.key} value={setup.key}>
              {setup.label}
            </TabsTrigger>
          ))}
        </TabsList>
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
