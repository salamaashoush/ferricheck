import { useEffect, useState } from "react";
import type { Tunnel } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { SecretReveal } from "#/components/app/secret-reveal";
import { StatusBadge } from "#/components/app/status";

/** One allowlist entry per line, as the allowlist fields take them. */
export function allowlistOf(text: string): string[] {
  return text
    .split("\n")
    .map((entry) => entry.trim())
    .filter(Boolean);
}

export function TunnelStatus({ tunnel }: { tunnel: Tunnel }) {
  if (tunnel.closedAt) return <StatusBadge status="cancelled" label="Closed" />;
  if (!tunnel.connected) return <StatusBadge status="offline" label="No agent" />;
  const agents = tunnel.agents.length;
  return <StatusBadge status="online" label={agents === 1 ? "1 agent" : `${agents} agents`} />;
}

/** The command that starts an agent for the tunnel, with its token when it was just shown. */
export function AgentCommand({ name, token }: { name: string; token?: string }) {
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  return (
    <CodeBlock
      label="Copy command"
      code={`FERRICHECK_URL=${origin} \\
FERRICHECK_TUNNEL_TOKEN=${token ?? "fct_..."} \\
ferricheck tunnel --name ${name}`}
    />
  );
}

/** A tunnel's token, right after it was made, with the command that uses it. */
export function TokenReveal({ title, name, token }: { title: string; name: string; token: string }) {
  return (
    <div className="flex flex-col gap-3">
      <SecretReveal
        title={title}
        value={token}
        hint="Start an agent with it inside the network the tunnel reaches. The token is shown once."
      />
      <AgentCommand name={name} token={token} />
      <p className="type-meta text-faint">
        Add <code className="font-mono">--allow</code> with allowlist entries to cap what one agent reaches, whatever
        the tunnel&apos;s allowlist says.
      </p>
    </div>
  );
}
