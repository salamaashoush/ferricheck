import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ShieldAlert } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { agentPolicyQuery, agentsQuery, keys, orgQuery } from "#/api/queries";
import type { Scope } from "#/lib/scopes";
import { ConnectedAgentsTable } from "#/components/app/connected-agents";
import { useConnectAgent } from "#/components/app/connect-agent";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { RadioCards } from "#/components/app/radio-cards";
import { ScopePicker } from "#/components/app/scope-picker";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/agents")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("agents.manage")) return;
    await Promise.all([
      context.queryClient.ensureQueryData(agentsQuery(params.org)),
      context.queryClient.ensureQueryData(agentPolicyQuery(params.org)),
    ]);
  },
  staticData: { crumb: "Connected agents" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Agents,
});

type Policy = Schemas["AgentPolicy"];

const DESCRIPTION =
  "Agents people in this organization connected. Each acts as the person who signed it in, never with more than their role and this policy allow.";

function Agents() {
  const { org } = Route.useParams();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  if (!organization.can.includes("agents.manage")) {
    return (
      <>
        <PageHeader title="Connected agents" description={DESCRIPTION} />
        <EmptyState
          icon={ShieldAlert}
          title="Only owners and admins manage connected agents"
          description="Your own agents, in every organization, are in your account."
          action={
            <Button size="sm" variant="outline" asChild>
              <Link to="/account/agents">Open your connected agents</Link>
            </Button>
          }
        />
      </>
    );
  }
  return <AdminView org={org} name={organization.name} />;
}

function AdminView({ org, name }: { org: string; name: string }) {
  const { data: agents } = useSuspenseQuery(agentsQuery(org));
  const { data: view } = useSuspenseQuery(agentPolicyQuery(org));
  const connect = useConnectAgent();
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/agents/{id}", { params: { path: { org, id } } })),
    {
      success: "Agent disconnected",
      invalidates: [
        [...keys.org(org), "agents"],
        ["me", "agents"],
      ],
      inline: true,
    },
  );
  const people = new Set(agents.map((agent) => agent.user.id)).size;
  return (
    <>
      <PageHeader title="Connected agents" description={DESCRIPTION} />
      <SettingsCard
        id="agents"
        title="Agents"
        description="Everyone's, with who authorized each. Disconnecting one stops its tokens at once."
        collapsible
        summary={
          agents.length === 0
            ? ["None connected"]
            : [
                `${agents.length} ${agents.length === 1 ? "agent" : "agents"}`,
                `${people} ${people === 1 ? "person" : "people"}`,
              ]
        }
        headerActions={
          agents.length > 0 ? (
            <Button size="sm" onClick={connect}>
              Connect an agent
            </Button>
          ) : undefined
        }
        hint={
          agents.length > 0
            ? `${agents.length} ${agents.length === 1 ? "agent" : "agents"} of ${people} ${people === 1 ? "person" : "people"}`
            : undefined
        }
        list={
          <ConnectedAgentsTable agents={agents} by="person" onDisconnect={(agent) => revoke.mutateAsync(agent.id)} />
        }
      />
      <Allowed org={org} name={name} policy={view.policy} />
      <ScopeLimit org={org} policy={view.policy} />
      <Clients org={org} policy={view.policy} known={view.clients} />
    </>
  );
}

function useSavePolicy(org: string, success: (policy: Policy) => string, inline = true) {
  return useAction(
    (policy: Policy) => unwrap(api.PUT("/api/v1/orgs/{org}/agent-policy", { params: { path: { org } }, body: policy })),
    {
      success: (saved) => success(saved.policy),
      invalidates: [
        [...keys.org(org), "agents"],
        ["me", "agents"],
      ],
      inline,
    },
  );
}

function Allowed({ org, name, policy }: { org: string; name: string; policy: Policy }) {
  const save = useSavePolicy(org, (saved) => (saved.allowed ? "Agents allowed" : "Agents turned off"), false);
  return (
    <SettingsCard
      id="allowed"
      title="Allow agents"
      description={`Whether people in ${name} may connect agents. Turning it off stops every connected agent at once; turning it on again lets them work.`}
      collapsible
      summary={[policy.allowed ? "Allowed" : "Off"]}
    >
      <Field orientation="horizontal" className="justify-between">
        <div className="flex flex-col gap-1">
          <FieldLabel htmlFor="agents-allowed">Agents may connect</FieldLabel>
          <FieldDescription>MCP clients and the ferricheck CLI, each signed in by a person here.</FieldDescription>
        </div>
        <Switch
          id="agents-allowed"
          checked={policy.allowed}
          disabled={save.isPending}
          onCheckedChange={(allowed) => save.mutate({ ...policy, allowed })}
        />
      </Field>
    </SettingsCard>
  );
}

type Limit = { limit: "role" | "chosen"; scopes: Scope[] };

const limitOf = (policy: Policy): Limit => ({
  limit: policy.scopes ? "chosen" : "role",
  scopes: policy.scopes ?? [],
});

function ScopeLimit({ org, policy }: { org: string; policy: Policy }) {
  const { draft, update, dirty, commit } = useDraft<Limit>(limitOf(policy));
  const save = useSavePolicy(org, (next) => (next.scopes ? "Agent scopes limited" : "Agent scopes follow each role"));
  return (
    <SettingsCard
      id="scopes"
      title="Scope limit"
      description="The most an agent may hold here. A lower limit narrows every connected agent at once, and the consent screen offers no more."
      collapsible
      summary={
        draft.limit === "role"
          ? ["Each person's role"]
          : [
              draft.scopes.length === 0
                ? "No scopes"
                : `${draft.scopes.length} ${draft.scopes.length === 1 ? "scope" : "scopes"}`,
            ]
      }
      hint={
        policy.allowed ? "Writing a resource includes reading it." : "Agents are off; this applies once they are on."
      }
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(
            { ...policy, scopes: draft.limit === "role" ? null : draft.scopes },
            { onSuccess: (next) => commit(limitOf(next.policy)) },
          ),
      }}
      error={save.error}
      errorTitle="Scope limit not saved"
    >
      <RadioCards
        legend="Scope limit"
        hideLegend
        name="agent-scope-limit"
        value={draft.limit}
        onValueChange={(limit) => update({ limit })}
        columns={2}
        options={[
          {
            value: "role",
            title: "Each person's role",
            description: "An agent may hold what the person who connects it holds.",
          },
          { value: "chosen", title: "At most these scopes", description: "Never more than the scopes ticked below." },
        ]}
      />
      {draft.limit === "chosen" && (
        <FieldSet>
          <FieldLegend variant="label">Scopes an agent may hold</FieldLegend>
          <ScopePicker value={draft.scopes} onChange={(scopes) => update({ scopes })} idPrefix="cap" />
        </FieldSet>
      )}
    </SettingsCard>
  );
}

type Known = Schemas["KnownClient"];
type Chosen = { limit: "any" | "chosen"; chosen: string[] };

const keyOf = (client: Pick<Known, "kind" | "value">) => `${client.kind}:${client.value}`;

const chosenOf = (policy: Policy): Chosen => ({
  limit: policy.clients ? "chosen" : "any",
  chosen: policy.clients
    ? [
        ...policy.clients.hosts.map((value) => keyOf({ kind: "host", value })),
        ...policy.clients.ids.map((value) => keyOf({ kind: "client", value })),
      ].sort()
    : [],
});

function Clients({ org, policy, known }: { org: string; policy: Policy; known: Known[] }) {
  const { draft, update, dirty, commit } = useDraft<Chosen>(chosenOf(policy));
  const [added, setAdded] = useState<Known[]>([]);
  const [host, setHost] = useState("");
  const listed = [...known, ...added.filter((extra) => !known.some((k) => keyOf(k) === keyOf(extra)))];
  const save = useSavePolicy(org, (next) =>
    next.clients ? "Only the chosen clients may connect" : "Any client may connect",
  );
  const toggle = (key: string, on: boolean) =>
    update({ chosen: on ? [...draft.chosen, key].sort() : draft.chosen.filter((chosen) => chosen !== key) });
  const addHost = () => {
    const value = host.trim().toLowerCase();
    if (!value) return;
    const extra: Known = { kind: "host", value, name: value };
    setAdded((current) => [...current, extra]);
    if (!draft.chosen.includes(keyOf(extra))) toggle(keyOf(extra), true);
    setHost("");
  };
  const body = (): Policy => {
    if (draft.limit === "any") return { ...policy, clients: null };
    const pick = (kind: Known["kind"]) =>
      draft.chosen.filter((key) => key.startsWith(`${kind}:`)).map((key) => key.slice(kind.length + 1));
    return { ...policy, clients: { hosts: pick("host"), ids: pick("client") } };
  };
  return (
    <SettingsCard
      id="clients"
      title="Clients"
      description="Which applications may connect. A client taken off the list stops working at once."
      collapsible
      summary={
        draft.limit === "any"
          ? ["Any client"]
          : [
              draft.chosen.length === 0
                ? "No clients"
                : `${draft.chosen.length} ${draft.chosen.length === 1 ? "client" : "clients"}`,
            ]
      }
      hint={
        policy.allowed
          ? "A host covers every client whose metadata document it serves."
          : "Agents are off; this applies once they are on."
      }
      save={{
        dirty,
        pending: save.isPending,
        onSave: () => save.mutate(body(), { onSuccess: (next) => commit(chosenOf(next.policy)) }),
      }}
      error={save.error}
      errorTitle="Clients not saved"
    >
      <RadioCards
        legend="Clients"
        hideLegend
        name="agent-clients"
        value={draft.limit}
        onValueChange={(limit) => update({ limit })}
        columns={2}
        options={[
          { value: "any", title: "Any client", description: "Any MCP client a person signs in, and the CLI." },
          { value: "chosen", title: "Only these clients", description: "Only the clients and hosts ticked below." },
        ]}
      />
      {draft.limit === "chosen" && (
        <FieldSet>
          <FieldLegend variant="label">Allowed clients</FieldLegend>
          {listed.length > 0 && (
            <div className="flex flex-col divide-y rounded-md border">
              {listed.map((client) => {
                const key = keyOf(client);
                const id = `client-${key.replace(/[^a-z0-9]/gi, "-")}`;
                return (
                  <label key={key} htmlFor={id} className="flex h-11 cursor-pointer items-center gap-3 px-3">
                    <Checkbox
                      id={id}
                      checked={draft.chosen.includes(key)}
                      onCheckedChange={(checked) => toggle(key, checked === true)}
                    />
                    <span className="min-w-0 flex-1 truncate">{client.name}</span>
                    <span className="min-w-0 shrink truncate font-mono type-meta text-muted-foreground">
                      {client.kind === "host"
                        ? `Documents from ${client.value}`
                        : client.value === "ferricheck-cli"
                          ? "ferricheck's own"
                          : "Registered client"}
                    </span>
                  </label>
                );
              })}
            </div>
          )}
          <div className="flex gap-2">
            <Input
              aria-label="Host"
              placeholder="claude.ai"
              value={host}
              autoComplete="off"
              spellCheck={false}
              className="font-mono sm:w-72"
              onChange={(event) => setHost(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.preventDefault();
                  addHost();
                }
              }}
            />
            <Button type="button" variant="outline" onClick={addHost} disabled={host.trim() === ""}>
              Add host
            </Button>
          </div>
          <FieldDescription>
            Clients appear here once someone connects them. Add the host of one that has not connected yet.
          </FieldDescription>
        </FieldSet>
      )}
    </SettingsCard>
  );
}
