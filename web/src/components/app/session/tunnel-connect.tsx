import { Link } from "@tanstack/react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Activity, Cable, KeyRound, Plus, RefreshCw, RotateCw, ShieldAlert, Unplug } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import { api, errorMessage, unwrap } from "#/api/client";
import { browserSessionQuery, keys, projectsQuery, tunnelInstallQuery, tunnelQuery, tunnelsQuery } from "#/api/queries";
import type { Tunnel } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { Disclosure } from "#/components/app/disclosure";
import { InlineAlert } from "#/components/app/inline-alert";
import { plural } from "#/components/app/locations";
import { StatusBadge, StatusDot } from "#/components/app/status";
import { managesTunnels } from "#/components/app/tunnels";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { may } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";
import { mintsTunnelKeys } from "#/lib/tunnels";

const NONE = "none";
const DEFAULT_DOCKER_IMAGE = "ghcr.io/ferricheck/ferricheck:latest";
const HAS_SCHEME_AUTHORITY = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//;
const UNSUPPORTED_SCHEME = /^(javascript|data|file|about|mailto|blob|chrome):/i;
const IPV4_RE = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;
const PORT_RANGE_RE = /^(\d+)-(\d+)$/;

function parseUrlLoose(raw: string): URL | null {
  const trimmed = raw.trim();
  if (!trimmed || /\s/.test(trimmed)) return null;
  let candidate: string;
  if (HAS_SCHEME_AUTHORITY.test(trimmed)) {
    candidate = trimmed;
  } else if (trimmed.startsWith("//")) {
    candidate = `https:${trimmed}`;
  } else if (UNSUPPORTED_SCHEME.test(trimmed)) {
    return null;
  } else {
    candidate = `http://${trimmed}`;
  }
  if (!URL.canParse(candidate)) return null;
  const parsed = new URL(candidate);
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  if (!parsed.hostname) return null;
  return parsed;
}

function parseIpv4Octets(host: string): [number, number, number, number] | null {
  const match = IPV4_RE.exec(host);
  if (!match) return null;
  const octets = [Number(match[1]), Number(match[2]), Number(match[3]), Number(match[4])] as const;
  if (octets.some((n) => !Number.isInteger(n) || n < 0 || n > 255)) return null;
  return [octets[0], octets[1], octets[2], octets[3]];
}

function ipv4ToInt(octets: [number, number, number, number]): number {
  return ((octets[0] << 24) | (octets[1] << 16) | (octets[2] << 8) | octets[3]) >>> 0;
}

function isLocalHost(rawHost: string): boolean {
  const host = rawHost.toLowerCase().replace(/\.$/, "");
  const unbracketed = host.startsWith("[") && host.endsWith("]") ? host.slice(1, -1) : host;

  if (unbracketed === "localhost" || unbracketed === "::1" || unbracketed === "0.0.0.0") {
    return true;
  }
  if (
    unbracketed.endsWith(".local") ||
    unbracketed.endsWith(".localhost") ||
    unbracketed.endsWith(".test") ||
    unbracketed.endsWith(".internal")
  ) {
    return true;
  }

  const ipv4 = parseIpv4Octets(unbracketed);
  if (ipv4) {
    const [a, b] = ipv4;
    if (a === 127) return true; // 127.0.0.0/8 loopback
    if (a === 10) return true; // 10.0.0.0/8 RFC1918
    if (a === 172 && b >= 16 && b <= 31) return true; // 172.16.0.0/12 RFC1918
    if (a === 192 && b === 168) return true; // 192.168.0.0/16 RFC1918
  }

  return false;
}

/**
 * Returns true when `raw` points at a loopback, mDNS/dev TLD, or RFC1918 private
 * network target that a remote runner cannot reach without a tunnel.
 */
export function isLocalTargetUrl(raw: string): boolean {
  const parsed = parseUrlLoose(raw);
  if (!parsed) return false;
  return isLocalHost(parsed.hostname);
}

/**
 * Extracts a normalized `host:port` allowlist entry from a URL (defaulting to
 * `80` for `http` and `443` for `https`, preserving IPv6 brackets `[::1]:3000`).
 */
export function extractAllowlistEntry(raw: string): string | null {
  const parsed = parseUrlLoose(raw);
  if (!parsed) return null;
  const hostLower = parsed.hostname.toLowerCase().replace(/\.$/, "");
  const formattedHost = hostLower.includes(":") && !hostLower.startsWith("[") ? `[${hostLower}]` : hostLower;
  const port = parsed.port || (parsed.protocol === "https:" ? "443" : "80");
  return `${formattedHost}:${port}`;
}

function splitHostPort(spec: string): { host: string; portSpec: string } | null {
  const trimmed = spec.trim().toLowerCase();
  if (!trimmed) return null;
  if (trimmed.startsWith("[")) {
    const close = trimmed.indexOf("]:");
    if (close <= 1) return null;
    const host = trimmed.slice(1, close).replace(/\.$/, "");
    const portSpec = trimmed.slice(close + 2);
    return host && portSpec ? { host, portSpec } : null;
  }
  const colon = trimmed.lastIndexOf(":");
  if (colon <= 0 || colon === trimmed.length - 1) return null;
  const host = trimmed.slice(0, colon).replace(/\.$/, "");
  const portSpec = trimmed.slice(colon + 1);
  return host && portSpec ? { host, portSpec } : null;
}

function portSpecMatches(rulePortSpec: string, targetPort: string): boolean {
  if (rulePortSpec === "*") return true;
  const targetNum = Number(targetPort);
  for (const part of rulePortSpec.split(",")) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    if (trimmed === "*" || trimmed === targetPort) return true;
    const range = PORT_RANGE_RE.exec(trimmed);
    if (range && Number.isInteger(targetNum)) {
      const start = Number(range[1]);
      const end = Number(range[2]);
      if (targetNum >= start && targetNum <= end) return true;
    }
  }
  return false;
}

function ipv4CidrMatches(ruleHost: string, targetHost: string): boolean {
  const slash = ruleHost.indexOf("/");
  if (slash <= 0) return false;
  const baseOctets = parseIpv4Octets(ruleHost.slice(0, slash));
  const targetOctets = parseIpv4Octets(targetHost);
  const prefix = Number(ruleHost.slice(slash + 1));
  if (!baseOctets || !targetOctets || !Number.isInteger(prefix) || prefix < 0 || prefix > 32) {
    return false;
  }
  if (prefix === 0) return true;
  const mask = (0xffffffff << (32 - prefix)) >>> 0;
  return (ipv4ToInt(baseOctets) & mask) === (ipv4ToInt(targetOctets) & mask);
}

function hostMatches(ruleHost: string, targetHost: string): boolean {
  if (ruleHost === targetHost) return true;
  if (ruleHost === "*") {
    // Rust's Host::Any (`*`) only allows public IPs and always refuses loopback/private hosts.
    return !isLocalHost(targetHost);
  }
  if (ruleHost.startsWith("*.")) {
    const suffix = ruleHost.slice(1);
    return targetHost.endsWith(suffix) && targetHost.length > suffix.length;
  }
  if (ruleHost.includes("/")) {
    return ipv4CidrMatches(ruleHost, targetHost);
  }
  return false;
}

/**
 * Checks whether any entry in `allowlist` permits reaching `entry` (`host:port`),
 * supporting case-insensitive exact match, port wildcards/ranges (`localhost:*`,
 * `localhost:3000-3010`), subdomain wildcards (`*.local:3000`), public-only `*:*`,
 * and IPv4 CIDRs.
 */
export function allowlistCovers(allowlist: readonly string[], entry: string): boolean {
  const normalizedEntry = entry.trim().toLowerCase();
  if (!normalizedEntry) return false;
  const target = splitHostPort(normalizedEntry);

  for (const rawRule of allowlist) {
    const rule = rawRule.trim().toLowerCase();
    if (!rule) continue;
    if (rule === normalizedEntry) return true;
    if (!target) continue;
    const parsedRule = splitHostPort(rule);
    if (!parsedRule) continue;
    if (hostMatches(parsedRule.host, target.host) && portSpecMatches(parsedRule.portSpec, target.portSpec)) {
      return true;
    }
  }
  return false;
}

/** Builds the copyable 1-line CLI command that starts a local tunnel agent. */
export function buildTunnelCliCommand(origin: string, token: string): string {
  const cleanOrigin = origin.replace(/\/+$/, "");
  return `FERRICHECK_URL=${cleanOrigin} FERRICHECK_TUNNEL_KEY=${token} ferricheck tunnel`;
}

function buildTunnelDockerCommand(origin: string, token: string, image?: string | null): string {
  const cleanOrigin = origin.replace(/\/+$/, "");
  return `docker run --rm --network host -e FERRICHECK_URL=${cleanOrigin} -e FERRICHECK_TUNNEL_KEY=${token} ${image || DEFAULT_DOCKER_IMAGE} ferricheck tunnel`;
}

function currentOrigin(): string {
  return typeof window !== "undefined" ? window.location.origin : "https://app.ferricheck.com";
}

function suggestTunnelName(existing: readonly Tunnel[], base = "local-dev"): string {
  const taken = new Set(existing.map((t) => t.name.toLowerCase()));
  if (!taken.has(base)) return base;
  for (let i = 2; i < 100; i++) {
    const candidate = `${base}-${i}`;
    if (!taken.has(candidate)) return candidate;
  }
  return `${base}-${Date.now().toString(36).slice(-4)}`;
}

function allowlistSummary(allowlist: readonly string[]): string {
  if (allowlist.length === 0) return "empty allowlist";
  if (allowlist.length <= 2) return allowlist.join(", ");
  return `${allowlist.slice(0, 2).join(", ")} +${allowlist.length - 2}`;
}

/**
 * Frictionless 2-step inline localhost tunnel setup that never navigates away
 * or drops form / live session state.
 */
export function InlineTunnelSetup({
  org,
  project,
  suggestedHostPort,
  existingTunnels = [],
  onConnected,
  onCancel,
  compact = false,
}: {
  org: string;
  project: string;
  suggestedHostPort?: string | null;
  existingTunnels?: readonly Tunnel[];
  onConnected: (tunnel: Tunnel) => void;
  onCancel?: () => void;
  compact?: boolean;
}) {
  const queryClient = useQueryClient();
  const { data: projects } = useQuery(projectsQuery(org));
  const currentProject = projects?.find((p) => p.slug === project);
  const canCreateNamed = mintsTunnelKeys(currentProject);

  const [mode, setMode] = useState<"named" | "ephemeral">(canCreateNamed ? "named" : "ephemeral");
  const [hostPort, setHostPort] = useState(suggestedHostPort || "localhost:3000");
  const [name, setName] = useState(() => suggestTunnelName(existingTunnels));
  const [created, setCreated] = useState<{ tunnel: Tunnel; token: string } | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const notifiedRef = useRef(false);
  const onConnectedRef = useRef(onConnected);
  useEffect(() => {
    onConnectedRef.current = onConnected;
  });

  // Sync mode default once project permissions load, before a tunnel is created.
  const syncedModeRef = useRef(false);
  useEffect(() => {
    if (currentProject && !syncedModeRef.current && !created) {
      syncedModeRef.current = true;
      setMode(mintsTunnelKeys(currentProject) ? "named" : "ephemeral");
    }
  }, [currentProject, created]);

  const effectiveMode = canCreateNamed ? mode : "ephemeral";

  const createMutation = useMutation({
    mutationFn: async () => {
      const entries = hostPort
        .split(/[,\n]+/)
        .map((item) => item.trim())
        .filter(Boolean);
      if (entries.length === 0) {
        throw new Error("Enter at least one target host:port, such as localhost:3000.");
      }
      if (effectiveMode === "named") {
        const chosenName = name.trim() || suggestTunnelName(existingTunnels);
        return unwrap(
          api.POST("/api/v1/orgs/{org}/projects/{project}/tunnels", {
            params: { path: { org, project } },
            body: {
              name: chosenName,
              allowlist: entries,
              description: "Local development tunnel",
            },
          }),
        );
      }
      return unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tunnels/ephemeral", {
          params: { path: { org, project } },
          body: { allowlist: entries },
        }),
      );
    },
    onSuccess: (made) => {
      setSubmitError(null);
      notifiedRef.current = false;
      setCreated({ tunnel: made.tunnel, token: made.key.token });
      void queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
    },
    onError: (err) => {
      setSubmitError(errorMessage(err));
    },
  });

  const watchedTunnel = useQuery({
    ...tunnelQuery(org, project, created?.tunnel.id ?? ""),
    enabled: Boolean(created),
    refetchInterval: (query) => (query.state.data && query.state.data.agentsOnline > 0 ? false : 3000),
  });

  const installInfo = useQuery({
    ...tunnelInstallQuery(org, project, created?.tunnel.id ?? ""),
    enabled: Boolean(created),
  });

  const liveTunnel = watchedTunnel.data ?? created?.tunnel;
  const connected = Boolean(liveTunnel && liveTunnel.agentsOnline > 0);

  useEffect(() => {
    if (connected && liveTunnel && !notifiedRef.current) {
      notifiedRef.current = true;
      void queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
      onConnectedRef.current(liveTunnel);
    }
  }, [connected, liveTunnel, org, queryClient]);

  if (!created) {
    return (
      <div className={cn("flex flex-col gap-3 rounded-lg border bg-sunken/60", compact ? "p-2.5" : "p-3")}>
        <div className="flex items-center justify-between gap-2">
          <span className="type-label text-foreground">Connect localhost</span>
          {onCancel && (
            <Button type="button" variant="ghost" size="sm" className="h-6 px-2 text-xs" onClick={onCancel}>
              Cancel
            </Button>
          )}
        </div>

        {canCreateNamed ? (
          <div className="grid grid-cols-2 gap-1 rounded-md border bg-card p-0.5" role="group" aria-label="Tunnel type">
            <button
              type="button"
              aria-pressed={effectiveMode === "named"}
              onClick={() => setMode("named")}
              className={cn(
                "rounded-sm px-2 py-1 text-xs font-medium transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                effectiveMode === "named" ? "bg-muted text-foreground" : "text-muted-foreground hover:text-foreground",
              )}
            >
              Reusable named
            </button>
            <button
              type="button"
              aria-pressed={effectiveMode === "ephemeral"}
              onClick={() => setMode("ephemeral")}
              className={cn(
                "rounded-sm px-2 py-1 text-xs font-medium transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                effectiveMode === "ephemeral"
                  ? "bg-muted text-foreground"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              One-time ephemeral
            </button>
          </div>
        ) : (
          <p className="type-meta text-muted-foreground">
            Creates a one-time localhost tunnel scoped to the target below — no project admin role needed.
          </p>
        )}

        <div className="flex flex-col gap-1.5">
          <Label htmlFor="inline-tunnel-target" className="type-meta text-muted-foreground">
            Target host:port
          </Label>
          <Input
            id="inline-tunnel-target"
            value={hostPort}
            onChange={(e) => setHostPort(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                e.stopPropagation();
                if (!createMutation.isPending) createMutation.mutate();
              }
            }}
            placeholder="localhost:3000"
            autoComplete="off"
            spellCheck={false}
            className="h-8 bg-card font-mono text-xs"
          />
          <p className="type-meta text-faint">
            Only this host and port are reachable through the tunnel (e.g.{" "}
            <span className="font-mono">localhost:3000</span> or <span className="font-mono">localhost:*</span>).
          </p>
        </div>

        {effectiveMode === "named" && (
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="inline-tunnel-name" className="type-meta text-muted-foreground">
              Tunnel name
            </Label>
            <Input
              id="inline-tunnel-name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  e.stopPropagation();
                  if (!createMutation.isPending) createMutation.mutate();
                }
              }}
              placeholder="local-dev"
              autoComplete="off"
              spellCheck={false}
              className="h-8 bg-card font-mono text-xs"
            />
          </div>
        )}

        {submitError && (
          <InlineAlert tone="bad" title="Could not create tunnel">
            {submitError}
          </InlineAlert>
        )}

        <div className="flex justify-end gap-2">
          <Button
            type="button"
            size="sm"
            className="h-7"
            disabled={createMutation.isPending || !hostPort.trim()}
            onClick={() => createMutation.mutate()}
          >
            {createMutation.isPending ? <Spinner /> : <Cable className="size-3.5" />}
            Generate CLI command
          </Button>
        </div>
      </div>
    );
  }

  const origin = currentOrigin();
  const cliCommand = buildTunnelCliCommand(origin, created.token);
  const dockerCommand = buildTunnelDockerCommand(origin, created.token, installInfo.data?.image);

  return (
    <div className={cn("flex flex-col gap-2.5 rounded-lg border bg-sunken/60", compact ? "p-2.5" : "p-3")}>
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className="truncate font-mono type-meta font-medium text-foreground">{created.tunnel.name}</span>
          {created.tunnel.ephemeral && (
            <Badge variant="outline" className="text-[11px] font-normal">
              One-time
            </Badge>
          )}
        </div>
        {onCancel && !connected && (
          <Button type="button" variant="ghost" size="sm" className="h-6 px-2 text-xs" onClick={onCancel}>
            Close
          </Button>
        )}
      </div>

      <p className="type-meta text-muted-foreground">Run this in a terminal on the machine running your local app:</p>

      <CodeBlock code={cliCommand} language="shell" label="Copy CLI command" wrap />

      <Disclosure label="Run with Docker instead">
        <CodeBlock code={dockerCommand} language="shell" label="Copy Docker command" wrap />
      </Disclosure>

      <div className="flex items-center justify-between gap-2 rounded-md border bg-card px-2.5 py-2">
        {connected ? (
          <span className="inline-flex items-center gap-2 type-meta font-medium text-ok-foreground">
            <StatusDot tone="ok" />
            Connected ({plural(liveTunnel?.agentsOnline ?? 1, "agent")})
          </span>
        ) : (
          <span className="inline-flex items-center gap-2 type-meta text-muted-foreground">
            <Spinner className="size-3.5" />
            Waiting for CLI… Run the command above in your terminal
          </span>
        )}
      </div>
    </div>
  );
}

/** Reconnect helper shown when a selected or attached tunnel has 0 agents online. */
function ReconnectTunnelBox({
  org,
  project,
  tunnel,
  canMintKeys,
}: {
  org: string;
  project: string;
  tunnel: Tunnel;
  canMintKeys: boolean;
}) {
  const queryClient = useQueryClient();
  const [mintedToken, setMintedToken] = useState<string | null>(null);
  const mintKey = useMutation({
    mutationFn: () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys", {
          params: { path: { org, project, id: tunnel.id } },
          body: { name: `session-${Date.now().toString(36).slice(-5)}` },
        }),
      ),
    onSuccess: (created) => {
      setMintedToken(created.token);
      toast.success("Fresh tunnel key minted");
      void queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
    },
    onError: (err) => toast.error(errorMessage(err)),
  });

  const command = buildTunnelCliCommand(currentOrigin(), mintedToken ?? "$FERRICHECK_TUNNEL_KEY");

  return (
    <div className="flex flex-col gap-2 rounded-md border bg-sunken/60 p-2.5">
      <div className="flex items-center justify-between gap-2">
        <span className="inline-flex items-center gap-1.5 type-meta font-medium text-warn-foreground">
          <StatusDot tone="warn" />
          No agent connected
        </span>
        {canMintKeys && !tunnel.ephemeral && !mintedToken && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            className="h-6 gap-1 px-2 text-xs"
            disabled={mintKey.isPending}
            onClick={() => mintKey.mutate()}
          >
            {mintKey.isPending ? <Spinner className="size-3" /> : <KeyRound className="size-3" />}
            Mint fresh key
          </Button>
        )}
      </div>
      <p className="type-meta text-muted-foreground">
        {mintedToken
          ? "Start your local tunnel agent with this fresh key:"
          : "Start the tunnel agent on your machine to bring it online:"}
      </p>
      <CodeBlock code={command} language="shell" label="Copy reconnect command" wrap />
    </div>
  );
}

/**
 * Always-visible tunnel selector and inline localhost setup for NewSessionDialog
 * (works for both Live Sessions and Recordings).
 */
export function SessionTunnelField({
  org,
  project,
  tunnels,
  value,
  onChange,
  url,
  proxyServer,
}: {
  org: string;
  project: string;
  tunnels: readonly Tunnel[];
  value: string;
  onChange: (tunnelId: string) => void;
  url: string;
  proxyServer: string;
}) {
  const queryClient = useQueryClient();
  const { data: projects } = useQuery(projectsQuery(org));
  const currentProject = projects?.find((p) => p.slug === project);
  const canMintKeys = mintsTunnelKeys(currentProject);
  const canManage = managesTunnels(currentProject);

  const [setupOpen, setSetupOpen] = useState(false);

  const openTunnels = useMemo(() => tunnels.filter((t) => !t.closedAt), [tunnels]);
  const selectedTunnel = openTunnels.find((t) => t.id === value);
  const proxySet = proxyServer.trim() !== "";
  const localTarget = isLocalTargetUrl(url);
  const targetEntry = localTarget ? extractAllowlistEntry(url) : null;
  const allowlistBlocked = Boolean(
    selectedTunnel && targetEntry && !allowlistCovers(selectedTunnel.allowlist, targetEntry),
  );

  const addAllowlist = useMutation({
    mutationFn: async ({ tunnel, entry }: { tunnel: Tunnel; entry: string }) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", {
          params: { path: { org, project, id: tunnel.id } },
          body: { allowlist: [...tunnel.allowlist, entry] },
        }),
      ),
    onSuccess: (updated, { entry }) => {
      toast.success(`Added ${entry} to ${updated.name}`);
      void queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
    },
    onError: (err) => toast.error(errorMessage(err)),
  });

  return (
    <Field>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <FieldLabel>Access localhost / private network (Tunnel)</FieldLabel>
        {!proxySet && (
          <Button
            type="button"
            variant={setupOpen ? "secondary" : "outline"}
            size="sm"
            className="h-7 gap-1 px-2 text-xs"
            onClick={() => setSetupOpen((open) => !open)}
          >
            <Plus className="size-3.5" />
            Connect localhost
          </Button>
        )}
      </div>

      {proxySet ? (
        <InlineAlert tone="info" title="Proxy is set">
          Sessions cannot combine a custom proxy with a tunnel. Clear the proxy under More options to route through a
          tunnel.
        </InlineAlert>
      ) : (
        <div className="flex flex-col gap-2.5">
          {openTunnels.length > 0 ? (
            <Select value={value || NONE} onValueChange={(next) => onChange(next === NONE ? "" : next)}>
              <SelectTrigger aria-label="Tunnel">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NONE}>None, straight from the location</SelectItem>
                {openTunnels.map((tunnel) => {
                  const online = tunnel.agentsOnline > 0;
                  return (
                    <SelectItem key={tunnel.id} value={tunnel.id}>
                      <span className="flex min-w-0 items-center gap-2">
                        <StatusDot tone={online ? "ok" : "warn"} />
                        <span className="font-mono">{tunnel.name}</span>
                        <span className={cn("type-meta", online ? "text-ok-foreground" : "text-warn-foreground")}>
                          {online ? `Online (${tunnel.agentsOnline})` : "Waiting for CLI"}
                        </span>
                        {tunnel.allowlist.length > 0 && (
                          <span className="hidden font-mono type-meta text-faint sm:inline">
                            · {allowlistSummary(tunnel.allowlist)}
                          </span>
                        )}
                      </span>
                    </SelectItem>
                  );
                })}
              </SelectContent>
            </Select>
          ) : (
            !setupOpen && (
              <FieldDescription>
                No tunnels connected yet. Connect localhost to open pages running on your machine or a private network.
              </FieldDescription>
            )
          )}

          {localTarget && !value && !setupOpen && (
            <InlineAlert
              tone="warn"
              title="Remote runners cannot reach localhost directly"
              action={
                <Button type="button" size="sm" variant="outline" onClick={() => setSetupOpen(true)}>
                  Connect {targetEntry ?? "localhost"}
                </Button>
              }
            >
              Connect a tunnel so the session can reach{" "}
              <span className="font-mono text-foreground">{targetEntry ?? "your local app"}</span>.
            </InlineAlert>
          )}

          {setupOpen && (
            <InlineTunnelSetup
              org={org}
              project={project}
              suggestedHostPort={targetEntry}
              existingTunnels={tunnels}
              onConnected={(tunnel) => {
                onChange(tunnel.id);
                setSetupOpen(false);
                toast.success(`Connected tunnel ${tunnel.name}`);
              }}
              onCancel={() => setSetupOpen(false)}
            />
          )}

          {selectedTunnel && (
            <div className="flex flex-col gap-2">
              {selectedTunnel.allowlist.length > 0 && (
                <div className="flex flex-wrap items-center gap-1">
                  <span className="type-meta text-muted-foreground">Allows:</span>
                  {selectedTunnel.allowlist.slice(0, 4).map((entry) => (
                    <Badge key={entry} variant="outline" className="font-mono text-[11px] font-normal">
                      {entry}
                    </Badge>
                  ))}
                  {selectedTunnel.allowlist.length > 4 && (
                    <span className="type-meta text-faint">+{selectedTunnel.allowlist.length - 4} more</span>
                  )}
                </div>
              )}

              {selectedTunnel.agentsOnline === 0 && (
                <ReconnectTunnelBox org={org} project={project} tunnel={selectedTunnel} canMintKeys={canMintKeys} />
              )}

              {allowlistBlocked && targetEntry && (
                <InlineAlert
                  tone="warn"
                  title={`${targetEntry} is not in ${selectedTunnel.name}'s allowlist`}
                  action={
                    canManage && !selectedTunnel.closedAt ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={addAllowlist.isPending}
                        onClick={() => addAllowlist.mutate({ tunnel: selectedTunnel, entry: targetEntry })}
                      >
                        {addAllowlist.isPending ? <Spinner /> : <Plus className="size-3.5" />}
                        Add {targetEntry} to allowlist
                      </Button>
                    ) : undefined
                  }
                >
                  {canManage
                    ? "Add it now so the runner's requests to this target aren't refused."
                    : "Ask a project admin to add this host:port to the tunnel's allowlist."}
                </InlineAlert>
              )}
            </div>
          )}
        </div>
      )}
    </Field>
  );
}

/**
 * Compact toolbar button + popover for attaching, switching, troubleshooting,
 * or detaching a localhost tunnel mid-session without restarting the browser.
 */
export function LiveTunnelPopover({
  org,
  project,
  session,
  currentUrl,
  driving,
  onReload,
  externalOpen,
  onExternalOpenChange,
  suggestedHostPort,
}: {
  org: string;
  project: string;
  session: BrowserSession;
  currentUrl: string;
  driving: boolean;
  onReload: () => void;
  externalOpen?: boolean;
  onExternalOpenChange?: (open: boolean) => void;
  suggestedHostPort?: string | null;
}) {
  const queryClient = useQueryClient();
  const [internalOpen, setInternalOpen] = useState(false);
  const [setupOpen, setSetupOpen] = useState(false);

  const open = externalOpen ?? internalOpen;
  const setOpen = (next: boolean) => {
    setInternalOpen(next);
    onExternalOpenChange?.(next);
    if (!next) setSetupOpen(false);
  };

  const tunnelsResult = useQuery({
    ...tunnelsQuery(org, project),
    refetchInterval: (query) => {
      if (open) return 3000;
      const attached = session.tunnel ? query.state.data?.find((t) => t.id === session.tunnel?.id) : undefined;
      return attached && attached.agentsOnline === 0 ? 3000 : false;
    },
  });
  const tunnels = useMemo(() => tunnelsResult.data ?? [], [tunnelsResult.data]);
  const openTunnels = useMemo(() => tunnels.filter((t) => !t.closedAt), [tunnels]);

  const { data: projects } = useQuery(projectsQuery(org));
  const currentProject = projects?.find((p) => p.slug === project);
  const canMintKeys = mintsTunnelKeys(currentProject);
  const canManage = managesTunnels(currentProject);
  const canEditSessionTunnel = may(session, "drive");

  const attachedRef = session.tunnel ?? null;
  const attachedTunnel = attachedRef ? tunnels.find((t) => t.id === attachedRef.id) : undefined;
  const attachedOffline = Boolean(attachedRef && attachedTunnel && attachedTunnel.agentsOnline === 0);

  const urlEntry = isLocalTargetUrl(currentUrl) ? extractAllowlistEntry(currentUrl) : null;
  const effectiveSuggested = suggestedHostPort ?? urlEntry;
  const allowlistBlocked = Boolean(attachedTunnel && urlEntry && !allowlistCovers(attachedTunnel.allowlist, urlEntry));

  // If opened externally for a localhost target and no tunnels exist yet, jump right to inline setup.
  useEffect(() => {
    if (
      open &&
      !attachedRef &&
      !session.proxy &&
      effectiveSuggested &&
      tunnelsResult.isSuccess &&
      openTunnels.length === 0
    ) {
      setSetupOpen(true);
    }
  }, [open, attachedRef, session.proxy, effectiveSuggested, tunnelsResult.isSuccess, openTunnels.length]);

  const updateTunnel = useMutation({
    mutationFn: (tunnelId: string | null) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/tunnel", {
          params: { path: { org, project, id: session.id } },
          body: { tunnelId },
        }),
      ),
    onSuccess: (updated, tunnelId) => {
      queryClient.setQueryData(browserSessionQuery(org, project, session.id).queryKey, updated);
      void queryClient.invalidateQueries({ queryKey: keys.sessions(org) });
      void queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
      setSetupOpen(false);
      if (tunnelId && updated.tunnel) {
        toast.success(`Routing through ${updated.tunnel.name}`, {
          action: driving
            ? {
                label: "Reload page",
                onClick: onReload,
              }
            : undefined,
        });
      } else {
        toast.success("Tunnel disconnected");
      }
    },
    onError: (err) => toast.error(errorMessage(err)),
  });

  const addAllowlist = useMutation({
    mutationFn: async ({ tunnel, entry }: { tunnel: Tunnel; entry: string }) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", {
          params: { path: { org, project, id: tunnel.id } },
          body: { allowlist: [...tunnel.allowlist, entry] },
        }),
      ),
    onSuccess: (updated, { entry }) => {
      void queryClient.invalidateQueries({ queryKey: keys.tunnels(org) });
      toast.success(`Added ${entry} to ${updated.name}`, {
        action: driving
          ? {
              label: "Reload",
              onClick: onReload,
            }
          : undefined,
      });
    },
    onError: (err) => toast.error(errorMessage(err)),
  });

  const otherTunnels = openTunnels.filter((t) => t.id !== attachedRef?.id);

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          type="button"
          variant={attachedRef ? "secondary" : "outline"}
          size="sm"
          className="h-7 gap-1.5 px-2 text-xs"
          aria-label={
            attachedRef
              ? `Tunnel ${attachedRef.name}${attachedOffline ? " (offline)" : ""}`
              : "Connect localhost tunnel"
          }
          title={
            attachedRef
              ? `Tunnel: ${attachedRef.name}${attachedOffline ? " (no agent connected)" : ""}`
              : "Route session through a localhost or private-network tunnel"
          }
        >
          {attachedRef ? (
            <>
              <StatusDot tone={attachedOffline ? "warn" : "ok"} />
              <span className="max-w-36 truncate">
                Tunnel: <span className="font-mono">{attachedRef.name}</span>
                {attachedOffline ? " (offline)" : ""}
              </span>
            </>
          ) : (
            <>
              <Cable className="size-3.5 shrink-0" aria-hidden />
              <span className="hidden sm:inline">Tunnel</span>
            </>
          )}
        </Button>
      </PopoverTrigger>

      <PopoverContent align="end" className="w-96 max-w-[calc(100vw-2rem)] p-3">
        <div className="flex flex-col gap-3">
          <div className="flex items-center justify-between gap-2">
            <h3 className="type-label text-foreground">Localhost & Private Tunnel</h3>
            {attachedRef && (
              <Link
                to="/$org/$project/tunnels/$tunnelId/traffic"
                params={{ org, project, tunnelId: attachedRef.id }}
                className="inline-flex items-center gap-1 type-meta text-link hover:underline"
              >
                <Activity className="size-3" />
                Traffic
              </Link>
            )}
          </div>

          {session.proxy ? (
            <InlineAlert tone="info" title="Custom proxy active">
              This session routes through <span className="font-mono">{session.proxy.server}</span>. Tunnels and custom
              proxies cannot be combined on the same session.
            </InlineAlert>
          ) : attachedRef ? (
            <>
              <div className="flex flex-col gap-2 rounded-md border bg-sunken/50 p-2.5">
                <div className="flex items-center justify-between gap-2">
                  <Link
                    to="/$org/$project/tunnels/$tunnelId"
                    params={{ org, project, tunnelId: attachedRef.id }}
                    className="truncate font-mono type-meta font-medium text-link hover:underline"
                  >
                    {attachedRef.name}
                  </Link>
                  {attachedTunnel ? (
                    <StatusBadge
                      status={attachedTunnel.agentsOnline > 0 ? "online" : "offline"}
                      tone={attachedTunnel.agentsOnline > 0 ? "ok" : "warn"}
                      label={attachedTunnel.agentsOnline > 0 ? `Online (${attachedTunnel.agentsOnline})` : "Offline"}
                      className="text-xs"
                    />
                  ) : (
                    <Badge variant="outline" className="text-[11px] font-normal">
                      Attached
                    </Badge>
                  )}
                </div>

                {attachedTunnel && (
                  <div className="flex flex-wrap items-center gap-1">
                    {attachedTunnel.allowlist.length > 0 ? (
                      attachedTunnel.allowlist.map((entry) => (
                        <Badge key={entry} variant="outline" className="bg-card font-mono text-[11px] font-normal">
                          {entry}
                        </Badge>
                      ))
                    ) : (
                      <span className="type-meta text-faint">Empty allowlist — requests are blocked.</span>
                    )}
                  </div>
                )}
              </div>

              {attachedTunnel && attachedTunnel.agentsOnline === 0 && (
                <ReconnectTunnelBox org={org} project={project} tunnel={attachedTunnel} canMintKeys={canMintKeys} />
              )}

              {allowlistBlocked && attachedTunnel && urlEntry && (
                <div className="flex flex-col gap-2 rounded-md border border-l-[3px] border-l-warn bg-card p-2.5">
                  <div className="flex items-start gap-2">
                    <ShieldAlert className="mt-0.5 size-4 shrink-0 text-warn-foreground" aria-hidden />
                    <div className="min-w-0 flex-1">
                      <p className="type-meta font-medium text-foreground">
                        <span className="font-mono">{urlEntry}</span> is blocked by allowlist
                      </p>
                      <p className="type-meta text-muted-foreground">
                        Add it to <span className="font-mono">{attachedTunnel.name}</span> so the live browser can load
                        this page.
                      </p>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {canManage && !attachedTunnel.closedAt && (
                      <Button
                        type="button"
                        size="sm"
                        className="h-7 gap-1 text-xs"
                        disabled={addAllowlist.isPending}
                        onClick={() => addAllowlist.mutate({ tunnel: attachedTunnel, entry: urlEntry })}
                      >
                        {addAllowlist.isPending ? <Spinner /> : <Plus className="size-3.5" />}
                        Add {urlEntry} to allowlist
                      </Button>
                    )}
                    {driving && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-7 gap-1 text-xs"
                        onClick={onReload}
                      >
                        <RotateCw className="size-3" />
                        Reload
                      </Button>
                    )}
                  </div>
                </div>
              )}

              {canEditSessionTunnel && (
                <>
                  {otherTunnels.length > 0 && !setupOpen && (
                    <div className="flex flex-col gap-1">
                      <span className="type-meta text-muted-foreground">Switch tunnel</span>
                      <div className="flex max-h-36 flex-col gap-1 overflow-y-auto">
                        {otherTunnels.map((tunnel) => {
                          const online = tunnel.agentsOnline > 0;
                          return (
                            <button
                              key={tunnel.id}
                              type="button"
                              disabled={updateTunnel.isPending}
                              onClick={() => updateTunnel.mutate(tunnel.id)}
                              className="flex items-center justify-between gap-2 rounded-md border bg-card px-2.5 py-1.5 text-left transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50"
                            >
                              <span className="flex min-w-0 items-center gap-2">
                                <StatusDot tone={online ? "ok" : "warn"} />
                                <span className="truncate font-mono type-meta text-foreground">{tunnel.name}</span>
                              </span>
                              <span className={cn("shrink-0 type-meta", online ? "text-ok-foreground" : "text-faint")}>
                                {online ? `Online (${tunnel.agentsOnline})` : "Offline"}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  )}

                  {setupOpen && (
                    <InlineTunnelSetup
                      org={org}
                      project={project}
                      suggestedHostPort={effectiveSuggested}
                      existingTunnels={tunnels}
                      compact
                      onConnected={(tunnel) => {
                        updateTunnel.mutate(tunnel.id);
                      }}
                      onCancel={() => setSetupOpen(false)}
                    />
                  )}

                  <div className="flex items-center justify-between gap-2 border-t pt-2">
                    {!setupOpen ? (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-7 gap-1 text-xs"
                        onClick={() => setSetupOpen(true)}
                      >
                        <Plus className="size-3.5" />
                        Connect localhost
                      </Button>
                    ) : (
                      <span />
                    )}
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="h-7 gap-1 text-xs text-bad-foreground hover:text-bad-foreground"
                      disabled={updateTunnel.isPending}
                      onClick={() => updateTunnel.mutate(null)}
                    >
                      {updateTunnel.isPending ? <Spinner /> : <Unplug className="size-3.5" />}
                      Disconnect tunnel
                    </Button>
                  </div>
                </>
              )}
            </>
          ) : (
            <>
              <p className="type-meta text-muted-foreground">
                Attach a tunnel mid-session without restarting the browser or losing cookies and recorded steps.
              </p>

              {canEditSessionTunnel ? (
                <>
                  {openTunnels.length > 0 && !setupOpen && (
                    <div className="flex max-h-48 flex-col gap-1 overflow-y-auto">
                      {openTunnels.map((tunnel) => {
                        const online = tunnel.agentsOnline > 0;
                        return (
                          <button
                            key={tunnel.id}
                            type="button"
                            disabled={updateTunnel.isPending}
                            onClick={() => updateTunnel.mutate(tunnel.id)}
                            className="flex flex-col gap-0.5 rounded-md border bg-card px-2.5 py-2 text-left transition-colors hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50"
                          >
                            <div className="flex items-center justify-between gap-2">
                              <span className="flex min-w-0 items-center gap-2">
                                <StatusDot tone={online ? "ok" : "warn"} />
                                <span className="truncate font-mono type-meta font-medium text-foreground">
                                  {tunnel.name}
                                </span>
                                {tunnel.ephemeral && (
                                  <Badge variant="outline" className="text-[10px] font-normal">
                                    One-time
                                  </Badge>
                                )}
                              </span>
                              <span
                                className={cn(
                                  "shrink-0 type-meta",
                                  online ? "text-ok-foreground" : "text-warn-foreground",
                                )}
                              >
                                {online ? `Online (${tunnel.agentsOnline})` : "Waiting for CLI"}
                              </span>
                            </div>
                            {tunnel.allowlist.length > 0 && (
                              <span className="truncate pl-4 font-mono text-[11px] text-faint">
                                {allowlistSummary(tunnel.allowlist)}
                              </span>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}

                  {setupOpen ? (
                    <InlineTunnelSetup
                      org={org}
                      project={project}
                      suggestedHostPort={effectiveSuggested}
                      existingTunnels={tunnels}
                      compact
                      onConnected={(tunnel) => {
                        updateTunnel.mutate(tunnel.id);
                      }}
                      onCancel={() => setSetupOpen(false)}
                    />
                  ) : (
                    <div className="flex items-center justify-between gap-2">
                      <Button
                        type="button"
                        variant={openTunnels.length === 0 ? "default" : "outline"}
                        size="sm"
                        className="h-7 gap-1.5 text-xs"
                        onClick={() => setSetupOpen(true)}
                      >
                        <Plus className="size-3.5" />
                        Connect {effectiveSuggested ?? "localhost"}
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        size="icon-sm"
                        className="size-7"
                        aria-label="Refresh tunnels"
                        title="Refresh tunnels"
                        onClick={() => void tunnelsResult.refetch()}
                      >
                        {tunnelsResult.isFetching ? (
                          <Spinner className="size-3.5" />
                        ) : (
                          <RefreshCw className="size-3.5" />
                        )}
                      </Button>
                    </div>
                  )}
                </>
              ) : (
                <p className="type-meta text-faint">
                  Only the session creator or a project admin can change this session's tunnel.
                </p>
              )}
            </>
          )}
        </div>
      </PopoverContent>
    </Popover>
  );
}
