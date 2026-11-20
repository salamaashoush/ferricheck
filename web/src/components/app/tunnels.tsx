import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { cn } from "cn";
import { MoreHorizontal, Pencil, Plus, Trash2, Unplug } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, tunnelChecksQuery } from "#/api/queries";
import type { Tunnel, TunnelAgent } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog, Modal } from "#/components/app/dialog";
import { plural } from "#/components/app/locations";
import type { InstallCommands } from "#/components/app/locations";
import { PageHeader } from "#/components/app/page";
import { StatusBadge, StatusDot, TEXT } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

/** Written in the help wherever a tunnel's status shows, so the word has one meaning. */
export const ONLINE_RULE =
  "Online means an agent holds a socket now. It says nothing about whether hosts answer; Traffic shows that.";

export const DEGRADED_RULE =
  "Degraded means an agent connected for 30 seconds holds fewer sockets than it asked for, or over a fifth of the last 15 minutes' connections (at least 5) were unreachable or timed out.";

/** One allowlist entry per line, as the allowlist fields take them. */
export function allowlistOf(text: string): string[] {
  return text
    .split("\n")
    .map((entry) => entry.trim())
    .filter(Boolean);
}

/**
 * An offline tunnel is a problem only when checks go through it; one that
 * never connected turns red once its alert went out. Unused tunnels stay calm.
 */
export function tunnelTone(tunnel: Tunnel): Tone | undefined {
  if (tunnel.status === "offline") return tunnel.attention ? "bad" : "neutral";
  if (tunnel.status === "never_connected" && tunnel.offlineAlertedAt) return "bad";
  return undefined;
}

export function TunnelStatus({ tunnel, className }: { tunnel: Tunnel; className?: string }) {
  return <StatusBadge status={tunnel.status} tone={tunnelTone(tunnel)} className={className} />;
}

export function AgentStatus({ agent }: { agent: TunnelAgent }) {
  return <StatusBadge status={agent.status} />;
}

/** Outdated or Unsupported beside an agent still listed, when its version is behind. */
export function AgentVersionBadge({ agent }: { agent: TunnelAgent }) {
  if (agent.status === "removed") return null;
  if (agent.versionStatus === "unsupported")
    return (
      <Badge variant="outline" className={cn("shrink-0 border-bad/40", TEXT.bad)}>
        Unsupported
      </Badge>
    );
  if (agent.versionStatus === "outdated")
    return (
      <Badge variant="outline" className="shrink-0">
        Outdated
      </Badge>
    );
  return null;
}

/** The name an agent was started with, when a rename left it behind. */
export function StartedAs({ agent, tunnel }: { agent: TunnelAgent; tunnel: Tunnel }) {
  if (!agent.nameGiven || agent.nameGiven === tunnel.name) return null;
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Badge variant="outline" tabIndex={0} className="shrink-0 font-normal">
          Started as <span className="font-mono">{agent.nameGiven}</span>
        </Badge>
      </TooltipTrigger>
      <TooltipContent>
        Its key decides the tunnel, so it kept working after the rename. Start it with --name {tunnel.name} to match.
      </TooltipContent>
    </Tooltip>
  );
}

/** A tunnel key as it can be shown after it was made: its prefix and last four characters. */
export function tunnelKeySuffix(key: { lastFour: string }): string {
  return `fct_…${key.lastFour}`;
}

/** Whether the caller may change the project's tunnels, as the API says. */
export function managesTunnels(project: { can: string[] } | undefined): boolean {
  return project?.can.includes("tunnels.edit") ?? false;
}

export const READ_ONLY = "Only this project's admins manage its tunnels.";

type Revealed = { id: string; name: string; token: string };

/**
 * A key just made, kept in this tab's memory so the page that installs an
 * agent can show it once; a reload forgets it, and it never reaches a URL.
 */
const revealed = new Map<string, Revealed>();

export function rememberKey(tunnelId: string, key: Revealed) {
  revealed.set(tunnelId, key);
}

export function takeKey(tunnelId: string): Revealed | undefined {
  const key = revealed.get(tunnelId);
  revealed.delete(tunnelId);
  return key;
}

/** "2 agents online", or "No agent". */
export function agentsLine(tunnel: Tunnel): string {
  if (tunnel.agentsOnline === 0) return "No agent";
  return `${plural(tunnel.agentsOnline, "agent")} online`;
}

/** The header every view of one tunnel shares. */
export function TunnelHeader({
  org,
  project,
  projectName,
  tunnel,
  admin,
  keyed,
}: {
  org: string;
  project: string;
  projectName?: string;
  tunnel: Tunnel;
  admin: boolean;
  /** May key and name tunnels: what a later run trusts a name to mean. */
  keyed: boolean;
}) {
  return (
    <PageHeader
      lead={<StatusDot status={tunnel.status} tone={tunnelTone(tunnel)} className="size-2.5" />}
      title={<span className="font-mono">{tunnel.name}</span>}
      badge={tunnel.ephemeral ? <Badge variant="outline">Run tunnel</Badge> : undefined}
      meta={[
        <TunnelStatus key="status" tunnel={tunnel} />,
        projectName,
        agentsLine(tunnel),
        tunnel.ephemeral ? null : plural(tunnel.checks, "check"),
        plural(tunnel.allowlist.length, "allowlist entry", "allowlist entries"),
        tunnel.minAgentVersion ? `Agents ${tunnel.minAgentVersion} or later` : null,
      ]}
      description={tunnel.description || undefined}
      actions={
        admin &&
        !tunnel.closedAt && (
          <>
            {keyed && !tunnel.ephemeral && (
              <Button asChild>
                <Link to="/$org/$project/tunnels/$tunnelId/agents/new" params={{ org, project, tunnelId: tunnel.id }}>
                  <Plus /> Add an agent
                </Link>
              </Button>
            )}
            <TunnelMenu org={org} project={project} tunnel={tunnel} renames={keyed} />
          </>
        )
      }
    />
  );
}

/** Checks a refusal to delete names before counting the rest. */
const NAMED = 10;

/**
 * Rename and delete a tunnel (close a run's), from its header on every tab.
 * A tunnel checks go through explains what blocks deleting it instead of
 * asking to confirm.
 */
export function TunnelMenu({
  org,
  project,
  tunnel,
  renames,
}: {
  org: string;
  project: string;
  tunnel: Tunnel;
  renames: boolean;
}) {
  const navigate = useNavigate();
  const [renaming, setRenaming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const blocked = !tunnel.ephemeral && tunnel.checks > 0;
  const checks = useQuery({ ...tunnelChecksQuery(org, project, tunnel.id), enabled: deleting && blocked });
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", {
          params: { path: { org, project, id: tunnel.id } },
        }),
      ),
    {
      success: tunnel.ephemeral ? `${tunnel.name} closed` : `${tunnel.name} deleted`,
      invalidates: [keys.tunnels(org)],
      onSuccess: () => {
        if (!tunnel.ephemeral) void navigate({ to: "/$org/$project/tunnels", params: { org, project } });
      },
      inline: true,
    },
  );
  const listed = checks.data?.items ?? [];
  const through = checks.data?.matched ?? 0;
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" size="icon" aria-label="More actions">
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          {renames && !tunnel.ephemeral && (
            <>
              <DropdownMenuItem onSelect={() => setRenaming(true)}>
                <Pencil /> Rename…
              </DropdownMenuItem>
              <DropdownMenuSeparator />
            </>
          )}
          <DropdownMenuItem variant="destructive" onSelect={() => setDeleting(true)}>
            <Trash2 /> {tunnel.ephemeral ? "Close tunnel…" : "Delete tunnel…"}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <RenameTunnelDialog org={org} project={project} tunnel={tunnel} open={renaming} onOpenChange={setRenaming} />
      {blocked ? (
        <Modal
          open={deleting}
          onOpenChange={setDeleting}
          title={`${tunnel.name} cannot be deleted yet`}
          description={`${plural(tunnel.checks, "check")} ${tunnel.checks === 1 ? "sends its" : "send their"} traffic through it. Pick another tunnel or none under Network in ${tunnel.checks === 1 ? "its" : "their"} form first.`}
          footer={
            <>
              <Button variant="outline" onClick={() => setDeleting(false)}>
                Close
              </Button>
              <Button asChild>
                <Link
                  to="/$org/$project/tunnels/$tunnelId/checks"
                  params={{ org, project, tunnelId: tunnel.id }}
                  onClick={() => setDeleting(false)}
                >
                  Show checks
                </Link>
              </Button>
            </>
          }
        >
          <ul className="flex flex-col divide-y rounded-md border">
            {checks.isPending ? (
              <li className="px-3 py-2.5 text-muted-foreground">Loading checks…</li>
            ) : (
              listed.slice(0, NAMED).map((check) => (
                <li key={check.id} className="flex items-center justify-between gap-3 px-3 py-2.5">
                  <span className="truncate font-medium">{check.name}</span>
                  <Link
                    to="/$org/$project/checks/$checkId/edit"
                    params={{ org, project, checkId: check.id }}
                    className="shrink-0 text-link hover:underline"
                  >
                    Edit check
                  </Link>
                </li>
              ))
            )}
            {through > NAMED && <li className="px-3 py-2.5 text-muted-foreground">and {through - NAMED} more</li>}
          </ul>
        </Modal>
      ) : (
        <ConfirmDialog
          open={deleting}
          onOpenChange={setDeleting}
          title={tunnel.ephemeral ? `Close ${tunnel.name}?` : `Delete ${tunnel.name}?`}
          description={
            tunnel.ephemeral
              ? "Its agent is dropped and the run's jobs reach nothing through it. What it carried stays listed."
              : "Its agents are dropped and its keys stop working. Suite runs and sessions that used it keep their records. This cannot be undone."
          }
          action={tunnel.ephemeral ? "Close tunnel" : "Delete tunnel"}
          onConfirm={() => remove.mutateAsync(undefined)}
        />
      )}
    </>
  );
}

export function RenameTunnelDialog({
  org,
  project,
  tunnel,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  tunnel: Tunnel;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState(tunnel.name);
  useEffect(() => {
    if (open) setName(tunnel.name);
  }, [open, tunnel.name]);
  const rename = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", {
          params: { path: { org, project, id: tunnel.id } },
          body: { name: name.trim() },
        }),
      ),
    { success: "Tunnel renamed", invalidates: [keys.tunnels(org)], inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      size="sm"
      title={`Rename ${tunnel.name}`}
      description="Agents keep working: their key decides the tunnel. Each shows the name it was started with until it starts with the new one."
      submitLabel="Rename tunnel"
      errorTitle="Tunnel not renamed"
      submitDisabled={!name.trim() || name.trim() === tunnel.name}
      onSubmit={() => rename.mutateAsync(undefined)}
    >
      <DialogField name="name">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="tunnel-name">Name</FieldLabel>
            <Input
              id="tunnel-name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoComplete="off"
              spellCheck={false}
              className="font-mono"
              aria-invalid={Boolean(error)}
            />
            {!error && <FieldDescription>Lowercase letters, digits, dots, dashes and underscores.</FieldDescription>}
          </Field>
        )}
      </DialogField>
    </FormDialog>
  );
}

/** Drop one agent, from its row: it is told to stop and stays out. */
export function AgentMenu({
  org,
  project,
  tunnel,
  agent,
}: {
  org: string;
  project: string;
  tunnel: Tunnel;
  agent: TunnelAgent;
}) {
  const [confirming, setConfirming] = useState(false);
  const name = agent.hostname ?? "this agent";
  const disconnect = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/agents/{agent}/disconnect", {
          params: { path: { org, project, id: tunnel.id, agent: agent.agentId } },
        }),
      ),
    { success: `${name} disconnected`, invalidates: [keys.tunnels(org)], inline: true },
  );
  if (agent.status !== "online") return null;
  const others =
    tunnel.agentsOnline > 1
      ? "The other agents carry the tunnel's traffic."
      : "No other agent is online, so connections through the tunnel fail until one is.";
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${name}`}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem variant="destructive" onSelect={() => setConfirming(true)}>
            <Unplug /> Disconnect…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title={`Disconnect ${name}?`}
        description={`Its sockets close, it stops, and the same process is refused if it tries again. ${others} Whatever started it may start it again as a new agent; revoke ${agent.keyName ? `the key ${agent.keyName}` : "its key"} to keep the host out.`}
        action="Disconnect agent"
        onConfirm={() => disconnect.mutateAsync(undefined)}
      />
    </>
  );
}

/** What changes the commands that start an agent. */
export type AgentOptions = {
  /** Sockets kept to the control plane. */
  sockets: number;
  /** The agent's own allowlist, space separated. */
  allow: string;
  /** Where it answers health probes; empty for none, except where the platform probes. */
  health: string;
};

export type AgentTarget = {
  origin: string;
  /** The tunnel key, once it is known; the commands read it from the environment otherwise. */
  key?: string;
  /** The tunnel's name: the agent's --name, and its Kubernetes objects'. */
  name: string;
  image: string;
};

/** The agent's environment, one `NAME=value` per entry, defaults left out. */
function agentEnvironment(target: AgentTarget, options: AgentOptions, key: string, health: string): [string, string][] {
  const env: [string, string][] = [
    ["FERRICHECK_URL", target.origin],
    ["FERRICHECK_TUNNEL_KEY", key],
    ["FERRICHECK_TUNNEL_NAME", target.name],
  ];
  if (options.sockets !== 3) env.push(["FERRICHECK_TUNNEL_CONNECTIONS", String(options.sockets)]);
  const allow = options.allow.trim().split(/\s+/).filter(Boolean).join(" ");
  if (allow) env.push(["FERRICHECK_TUNNEL_ALLOW", allow]);
  if (health) env.push(["FERRICHECK_TUNNEL_HEALTH_ADDR", health]);
  return env;
}

/** `NAME=value`, quoted when the value has spaces, wildcards or a variable. */
function assignment([name, value]: [string, string]): string {
  return /[\s*$]/.test(value) ? `${name}="${value}"` : `${name}=${value}`;
}

export function agentInstallCommands(target: AgentTarget, options: AgentOptions): InstallCommands {
  const health = options.health.trim();
  const shell = agentEnvironment(target, options, target.key ?? "$FERRICHECK_TUNNEL_KEY", health);
  const docker = [
    `docker run -d --name ferricheck-tunnel --hostname "$(hostname)" --restart unless-stopped`,
    "  --network host",
    ...shell.map((entry) => `  -e ${assignment(entry)}`),
    `  ${target.image} ferricheck tunnel`,
  ].join(" \\\n");
  const compose = [
    "services:",
    "  tunnel:",
    `    image: ${target.image}`,
    "    command: ferricheck tunnel",
    "    restart: unless-stopped",
    "    network_mode: host",
    "    environment:",
    ...agentEnvironment(target, options, target.key ?? "${FERRICHECK_TUNNEL_KEY}", health).map(
      ([name, value]) => `      ${name}: "${value}"`,
    ),
  ].join("\n");
  const name = `ferricheck-tunnel-${target.name.replaceAll(/[^a-z0-9-]/g, "-")}`;
  const probe = health || "0.0.0.0:9090";
  const port = probe.split(":").pop() ?? "9090";
  const kubernetes = [
    ...(target.key
      ? ["apiVersion: v1", "kind: Secret", "metadata:", `  name: ${name}`, "stringData:", `  key: ${target.key}`, "---"]
      : [`# kubectl create secret generic ${name} --from-literal=key="$FERRICHECK_TUNNEL_KEY"`]),
    "apiVersion: apps/v1",
    "kind: Deployment",
    "metadata:",
    `  name: ${name}`,
    "spec:",
    "  replicas: 2",
    "  selector:",
    `    matchLabels: { app: ${name} }`,
    "  template:",
    "    metadata:",
    `      labels: { app: ${name} }`,
    "    spec:",
    "      containers:",
    "        - name: tunnel",
    `          image: ${target.image}`,
    '          args: ["ferricheck", "tunnel"]',
    "          env:",
    ...agentEnvironment(target, options, "", probe).flatMap(([variable, value]) =>
      variable === "FERRICHECK_TUNNEL_KEY"
        ? [`            - name: ${variable}`, `              valueFrom: { secretKeyRef: { name: ${name}, key: key } }`]
        : [`            - name: ${variable}`, `              value: "${value}"`],
    ),
    `          ports: [{ name: health, containerPort: ${port} }]`,
    "          livenessProbe: { httpGet: { path: /healthz, port: health } }",
    "          readinessProbe: { httpGet: { path: /readyz, port: health } }",
  ].join("\n");
  const systemd = [
    "# /etc/systemd/system/ferricheck-tunnel.service",
    "[Unit]",
    "Description=ferricheck tunnel agent",
    "After=network-online.target",
    "Wants=network-online.target",
    "",
    "[Service]",
    ...agentEnvironment(target, options, target.key ?? "<tunnel key>", health).map(
      (entry) => `Environment=${assignment(entry)}`,
    ),
    "ExecStart=/usr/local/bin/ferricheck tunnel",
    "Restart=always",
    "User=ferricheck",
    "",
    "[Install]",
    "WantedBy=multi-user.target",
  ].join("\n");
  const binary = [...shell.map(assignment), "ferricheck tunnel"].join(" \\\n");
  return { docker, compose, kubernetes, systemd, binary };
}

export const AGENT_NOTES: Record<keyof InstallCommands, string> = {
  docker:
    "On a machine inside the network. Host networking lets it reach what the machine reaches, localhost included. Each container is an agent of its own.",
  compose: "Add the service to a compose file on a machine inside the network, then docker compose up -d.",
  kubernetes:
    "kubectl apply -f this file. Each pod is an agent of its own and shares the traffic; the readiness probe passes while it holds a socket.",
  systemd: "Then sudo systemctl enable --now ferricheck-tunnel. The machine needs ferricheck on its path.",
  binary: "In a shell on the machine. Stopping it with Ctrl-C says goodbye, so the page reads disconnected, not lost.",
};
