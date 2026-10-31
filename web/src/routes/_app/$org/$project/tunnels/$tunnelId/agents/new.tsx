import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useCallback, useEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, tunnelAgentsQuery, tunnelInstallQuery, tunnelKeysQuery, tunnelQuery } from "#/api/queries";
import type { TunnelAgent, TunnelKey } from "#/api/queries";
import { InstallTabs, keyExpired, plural } from "#/components/app/locations";
import { Narrow, Page, PageHeader } from "#/components/app/page";
import { RadioCards } from "#/components/app/radio-cards";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusDot } from "#/components/app/status";
import { AGENT_NOTES, agentInstallCommands, takeKey, tunnelKeySuffix } from "#/components/app/tunnels";
import type { AgentOptions } from "#/components/app/tunnels";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { ago, day } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/tunnels/$tunnelId/agents/new")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(tunnelInstallQuery(params.org, params.project, params.tunnelId)),
      context.queryClient.ensureQueryData(tunnelKeysQuery(params.org, params.project, params.tunnelId)),
    ]),
  staticData: { crumb: "Add an agent" },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: AddAgent,
});

type Made = { id: string; name: string; token: string };

/** A key name no key here has yet: `default` first, then the tunnel's name and a number. */
function nextKeyName(tunnel: string, existing: TunnelKey[]): string {
  const taken = new Set(existing.map((key) => key.name));
  if (!taken.has("default")) return "default";
  let n = existing.length + 1;
  while (taken.has(`${tunnel}-${n}`)) n += 1;
  return `${tunnel}-${n}`;
}

function keyLabel(key: TunnelKey): string {
  return [
    key.name,
    tunnelKeySuffix(key),
    key.lastUsedAt ? `last used ${ago(key.lastUsedAt)}` : "never used",
    key.expiresAt && (keyExpired(key) ? "expired" : `expires ${day(key.expiresAt)}`),
  ]
    .filter(Boolean)
    .join(" · ");
}

/** The agent that connected with `key` since the page started watching. */
function joinedSince(agents: TunnelAgent[] | undefined, key: string, before: Map<string, string>) {
  return agents?.find(
    (agent) =>
      agent.keyId === key &&
      agent.status === "online" &&
      (!before.has(agent.agentId) || before.get(agent.agentId) !== agent.connectedAt),
  );
}

function Troubleshooting() {
  return (
    <Collapsible className="pl-[18px]">
      <CollapsibleTrigger className="group inline-flex items-center gap-1 rounded-sm font-medium text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
        <ChevronRight className="size-4 transition-transform group-data-[state=open]:rotate-90" />
        It does not connect
      </CollapsibleTrigger>
      <CollapsibleContent>
        <ul className="mt-2 flex max-w-[72ch] list-disc flex-col gap-1.5 pl-5 type-prose text-muted-foreground">
          <li>
            <span className="text-foreground">Refused the key:</span> it was mistyped, has expired or was revoked.
            Create another key and start the agent with it.
          </li>
          <li>
            <span className="text-foreground">Needs a newer agent:</span> the agent predates this server. Start the
            current image or binary.
          </li>
          <li>
            <span className="text-foreground">Cannot reach the server:</span> the agent needs outbound HTTPS to the
            address in <code className="font-mono type-meta">FERRICHECK_URL</code>.
          </li>
          <li>
            <span className="text-foreground">Certificate errors</span> behind a proxy that inspects TLS: give the agent
            your company&apos;s CA with <code className="font-mono type-meta">FERRICHECK_CA_FILE</code>.
          </li>
        </ul>
      </CollapsibleContent>
    </Collapsible>
  );
}

function Connection({
  org,
  project,
  tunnelId,
  agent,
  onAnother,
}: {
  org: string;
  project: string;
  tunnelId: string;
  agent?: TunnelAgent;
  onAnother: () => void;
}) {
  return (
    <SettingsCard
      id="connection"
      title="Connection"
      description="This turns as soon as an agent connects with the key; there is nothing to refresh."
      actions={
        agent && (
          <>
            <Button variant="outline" size="sm" onClick={onAnother}>
              Add another
            </Button>
            <Button asChild size="sm">
              <Link to="/$org/$project/tunnels/$tunnelId" params={{ org, project, tunnelId }}>
                Go to the tunnel
              </Link>
            </Button>
          </>
        )
      }
    >
      {agent ? (
        <div role="status" className="flex flex-col gap-1.5">
          <span className="flex items-center gap-2.5 font-medium">
            <StatusDot status="online" />
            {agent.hostname ?? "An agent"} connected
          </span>
          <span className="pl-[18px] text-muted-foreground">
            {[
              agent.version && `ferricheck ${agent.version}`,
              `${agent.sockets} of ${plural(agent.socketsWanted, "socket")}`,
              agent.address && `from ${agent.address}`,
              agent.allowlist && `reaches only ${agent.allowlist.join(", ")}`,
            ]
              .filter(Boolean)
              .join(" · ")}
          </span>
        </div>
      ) : (
        <div role="status" className="flex flex-col gap-3">
          <div className="flex flex-col gap-1.5">
            <span className="flex items-center gap-2.5 font-medium">
              <StatusDot status="never_connected" />
              Waiting for an agent to connect…
            </span>
            <span className="pl-[18px] text-muted-foreground">
              Start one with a command above. It shows here as soon as it connects.
            </span>
          </div>
          <Troubleshooting />
        </div>
      )}
    </SettingsCard>
  );
}

function AddAgent() {
  const { org, project, tunnelId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const { data: install } = useSuspenseQuery(tunnelInstallQuery(org, project, tunnelId));
  const { data: existing } = useSuspenseQuery(tunnelKeysQuery(org, project, tunnelId));
  // A key the previous page made and could show only here.
  const [created, setCreated] = useState<Made | undefined>(() => takeKey(tunnelId));
  const [mode, setMode] = useState<"create" | "existing">(created || existing.length === 0 ? "create" : "existing");
  const [keyName, setKeyName] = useState(() => nextKeyName(tunnel.name, existing));
  const [chosen, setChosen] = useState<string>(existing[0]?.id ?? "");
  const [before, setBefore] = useState<Map<string, string>>();
  const [options, setOptions] = useState<AgentOptions>({ sockets: 3, allow: "", health: "" });
  const update = (patch: Partial<AgentOptions>) => setOptions((current) => ({ ...current, ...patch }));
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);

  const watched = mode === "create" ? created?.id : chosen || undefined;
  const watch = useCallback(async () => {
    const listed = await queryClient.fetchQuery({ ...tunnelAgentsQuery(org, project, tunnelId), staleTime: 0 });
    setBefore(new Map(listed.filter((a) => a.status === "online").map((a) => [a.agentId, a.connectedAt])));
  }, [queryClient, org, project, tunnelId]);
  useEffect(() => {
    if (watched) void watch();
    else setBefore(undefined);
  }, [watched, watch]);
  const agents = useQuery({
    ...tunnelAgentsQuery(org, project, tunnelId),
    enabled: Boolean(watched && before),
    // Events turn the card at once; polling covers a stream that dropped.
    refetchInterval: (query) => (watched && before && !joinedSince(query.state.data, watched, before) ? 5000 : false),
  });
  const joined = watched && before ? joinedSince(agents.data, watched, before) : undefined;

  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys", {
          params: { path: { org, project, id: tunnelId } },
          body: { name: keyName.trim() },
        }),
      ),
    {
      success: (made) => `Key ${made.key.name} created`,
      invalidates: [keys.tunnels(org)],
      onSuccess: (made) => setCreated({ id: made.key.id, name: made.key.name, token: made.token }),
      inline: true,
    },
  );
  const commands = agentInstallCommands(
    {
      origin,
      key: mode === "create" ? created?.token : undefined,
      name: tunnel.name,
      image: install.image ?? `registry.example.com/ferricheck:${install.version}`,
    },
    options,
  );
  const chosenKey = existing.find((key) => key.id === chosen);
  return (
    <Page>
      <PageHeader
        title="Add an agent"
        description={`Agents for ${tunnel.name} run inside the network it reaches and connect out to ferricheck over HTTPS, so nothing needs to be opened inbound. Start several with one key for redundancy; each appears by itself.`}
      />
      <Narrow>
        <SettingsCard
          id="key"
          title="Key"
          description="Agents start with one of the tunnel's keys, and the key decides the tunnel. Make one per host or rotation, so one can be revoked without stopping the others."
          actions={
            mode === "create" &&
            !created && (
              <Button
                size="sm"
                disabled={!keyName.trim() || create.isPending}
                aria-busy={create.isPending || undefined}
                onClick={() => create.mutate(undefined)}
              >
                {create.isPending && <Spinner />}
                Create key
              </Button>
            )
          }
          error={create.error}
          errorTitle="Key not created"
          hint={
            mode === "create" ? (
              created ? (
                `${created.name} is listed with the tunnel's keys from now on.`
              ) : (
                "The commands below carry the key once it is made."
              )
            ) : (
              <>
                The commands read the key from <code className="font-mono type-meta">FERRICHECK_TUNNEL_KEY</code> where
                they run.
              </>
            )
          }
        >
          {existing.length > 0 && !created && (
            <RadioCards
              legend="Key"
              hideLegend
              name="key-mode"
              columns={2}
              value={mode}
              onValueChange={setMode}
              options={[
                {
                  value: "existing",
                  title: "Use a key you already have",
                  description: "For another agent beside the ones running.",
                },
                { value: "create", title: "Create a key", description: "Shown once, then filled into the commands." },
              ]}
            />
          )}
          {mode === "create" ? (
            created ? (
              <SecretReveal
                title={`Key ${created.name}`}
                value={created.token}
                hint="Copy it now; it is not shown again. Store it as a secret wherever agents start."
              />
            ) : (
              <Field className="sm:max-w-sm">
                <FieldLabel htmlFor="key-name">Name</FieldLabel>
                <Input
                  id="key-name"
                  value={keyName}
                  onChange={(e) => setKeyName(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && keyName.trim() && !create.isPending) create.mutate(undefined);
                  }}
                  autoComplete="off"
                  spellCheck={false}
                />
                <FieldDescription>After the host or the rotation it is for.</FieldDescription>
              </Field>
            )
          ) : (
            <Field className="sm:max-w-md">
              <FieldLabel htmlFor="key-existing">Key</FieldLabel>
              <Select value={chosen} onValueChange={setChosen}>
                <SelectTrigger id="key-existing" className="w-full">
                  <SelectValue placeholder="Pick a key" />
                </SelectTrigger>
                <SelectContent>
                  {existing.map((key) => (
                    <SelectItem key={key.id} value={key.id}>
                      {keyLabel(key)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <FieldDescription>
                {chosenKey && chosenKey.agents > 0
                  ? `${plural(chosenKey.agents, "agent")} connected with it now.`
                  : "A key is shown only when it is made."}
              </FieldDescription>
            </Field>
          )}
        </SettingsCard>

        <SettingsCard
          id="options"
          title="Options"
          description="What each agent keeps and reaches. They change the commands below; nothing is saved."
        >
          <div className="grid gap-5 sm:grid-cols-2">
            <Field>
              <FieldLabel htmlFor="agent-sockets">Sockets</FieldLabel>
              <Input
                id="agent-sockets"
                type="number"
                min={1}
                max={8}
                value={options.sockets}
                onChange={(e) => update({ sockets: Math.min(8, Math.max(1, Number(e.target.value) || 1)) })}
              />
              <FieldDescription>
                Connections it keeps to ferricheck and spreads traffic across; 3 suits most.
              </FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="agent-health">Health address</FieldLabel>
              <Input
                id="agent-health"
                placeholder="127.0.0.1:9090"
                value={options.health}
                onChange={(e) => update({ health: e.target.value })}
                autoComplete="off"
                spellCheck={false}
                className="font-mono"
              />
              <FieldDescription>
                Optional: /healthz while it runs, /readyz while it holds a socket. Kubernetes always gets one.
              </FieldDescription>
            </Field>
          </div>
          <Field>
            <FieldLabel htmlFor="agent-allow">Its own allowlist</FieldLabel>
            <Input
              id="agent-allow"
              placeholder="*.corp.example.com:443 10.0.0.0/8:5432"
              value={options.allow}
              onChange={(e) => update({ allow: e.target.value })}
              autoComplete="off"
              spellCheck={false}
              className="font-mono"
            />
            <FieldDescription>
              Optional, separated by spaces. The agent reaches only what both this and the tunnel&apos;s allowlist
              admit, whatever the tunnel&apos;s says later.
            </FieldDescription>
          </Field>
        </SettingsCard>

        <SettingsCard
          id="install"
          title="Install"
          description={
            mode === "create" && !created
              ? "Start agents on machines inside the network the tunnel reaches. The key fills in once you create it."
              : "Start agents on machines inside the network the tunnel reaches. Stopping one says goodbye, so it reads disconnected rather than lost."
          }
          hint={
            install.image ? undefined : (
              <>
                Set <code className="font-mono type-meta">FERRICHECK_RUNNER_IMAGE</code> on this server to show your
                registry&apos;s image here.
              </>
            )
          }
        >
          <InstallTabs commands={commands} notes={AGENT_NOTES} />
        </SettingsCard>

        {watched && (
          <Connection org={org} project={project} tunnelId={tunnelId} agent={joined} onAnother={() => void watch()} />
        )}
      </Narrow>
    </Page>
  );
}
