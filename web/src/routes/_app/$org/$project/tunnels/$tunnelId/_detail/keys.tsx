import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { KeyRound, MoreHorizontal, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, projectsQuery, tunnelKeysQuery, tunnelQuery } from "#/api/queries";
import type { TunnelKey } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ConfirmDialog, DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { keyExpired, plural } from "#/components/app/locations";
import { SecretReveal } from "#/components/app/secret-reveal";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { READ_ONLY, rememberKey, tunnelKeySuffix } from "#/components/app/tunnels";
import { mintsTunnelKeys } from "#/lib/tunnels";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { day } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/$project/tunnels/$tunnelId/_detail/keys")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Keys") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: KeysTab,
});

const EXPIRY = [
  { value: "never", label: "Never" },
  { value: "30", label: "In 30 days" },
  { value: "90", label: "In 90 days" },
  { value: "365", label: "In a year" },
] as const;

function KeysTab() {
  const { org, project, tunnelId } = Route.useParams();
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const admin = mintsTunnelKeys(projects.find((p) => p.id === tunnel.projectId));
  const list = useQuery(tunnelKeysQuery(org, project, tunnelId));
  const [creating, setCreating] = useState(false);
  const [revoking, setRevoking] = useState<TunnelKey>();
  const create = admin && (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> Create key
    </Button>
  );
  return (
    <>
      <PanelToolbar
        description={
          admin
            ? "Agents start with a key, and the key decides the tunnel. To rotate, create a second key, restart the agents with it, then revoke the first: both work meanwhile."
            : READ_ONLY
        }
      >
        {(list.data?.length ?? 0) > 0 && create}
      </PanelToolbar>
      <DataTable<TunnelKey>
        label="Keys"
        rows={list.data}
        loading={list.isPending}
        error={list.error}
        onRetry={() => void list.refetch()}
        rowKey={(key) => key.id}
        empty={
          <EmptyState
            icon={KeyRound}
            title="No keys"
            description="Create one to start agents. Agents connected with a revoked key keep their sockets only until they reconnect."
            action={create}
          />
        }
        columns={[
          {
            id: "name",
            header: "Name",
            grow: true,
            cell: (key) => <span className="truncate font-medium">{key.name}</span>,
          },
          {
            id: "key",
            header: "Key",
            hideBelow: "sm",
            cell: (key) => <span className="font-mono type-meta text-muted-foreground">{tunnelKeySuffix(key)}</span>,
          },
          {
            id: "agents",
            header: "Agents",
            align: "end",
            hideBelow: "sm",
            cell: (key) => <span className="tabular-nums">{key.agents}</span>,
          },
          {
            id: "used",
            header: "Last used",
            align: "end",
            hideBelow: "md",
            cell: (key) =>
              key.lastUsedAt ? (
                <Timestamp iso={key.lastUsedAt} className="text-muted-foreground" />
              ) : (
                <span className="text-muted-foreground">Never</span>
              ),
          },
          {
            id: "expires",
            header: "Expires",
            hideBelow: "md",
            cell: (key) =>
              keyExpired(key) ? (
                <StatusBadge status="expired" />
              ) : (
                <span className="text-muted-foreground">{key.expiresAt ? day(key.expiresAt) : "Never"}</span>
              ),
          },
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-10",
            cell: (key) =>
              admin && (
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button variant="ghost" size="icon-sm" aria-label={`Actions for key ${key.name}`}>
                      <MoreHorizontal />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="end">
                    <DropdownMenuItem variant="destructive" onSelect={() => setRevoking(key)}>
                      <Trash2 /> Revoke…
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
              ),
          },
        ]}
      />
      {admin && (
        <CreateKeyDialog org={org} project={project} tunnelId={tunnelId} open={creating} onOpenChange={setCreating} />
      )}
      {revoking && (
        <RevokeKeyDialog
          org={org}
          project={project}
          tunnelId={tunnelId}
          tunnelKey={revoking}
          onOpenChange={(open) => !open && setRevoking(undefined)}
        />
      )}
    </>
  );
}

function CreateKeyDialog({
  org,
  project,
  tunnelId,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  tunnelId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [expiry, setExpiry] = useState<(typeof EXPIRY)[number]["value"]>("never");
  const [created, setCreated] = useState<{ id: string; name: string; token: string }>();
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys", {
          params: { path: { org, project, id: tunnelId } },
          body: {
            name: name.trim(),
            expiresAt:
              expiry === "never" ? undefined : new Date(Date.now() + Number(expiry) * 86_400_000).toISOString(),
          },
        }),
      ),
    {
      success: (made) => `Key ${made.key.name} created`,
      invalidates: [keys.tunnels(org)],
      onSuccess: (made) => setCreated({ id: made.key.id, name: made.key.name, token: made.token }),
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setExpiry("never");
          setCreated(undefined);
        }
      }}
      title={created ? `Key ${created.name}` : "Create a key"}
      description={
        created
          ? "Start agents with FERRICHECK_TUNNEL_KEY set to it. Copy it now; it is not shown again."
          : "Any number of agents can start with one key; each appears by itself when it connects."
      }
      submitLabel="Create key"
      errorTitle="Key not created"
      submitDisabled={!name.trim()}
      onSubmit={async () => {
        await create.mutateAsync(undefined);
        return KEEP_OPEN;
      }}
      result={
        created && (
          <div className="flex flex-col gap-3">
            <SecretReveal
              title={`Key ${created.name}`}
              value={created.token}
              hint="Store it as a secret wherever agents start."
            />
            <p className="type-meta text-muted-foreground">
              <Link
                to="/$org/$project/tunnels/$tunnelId/agents/new"
                params={{ org, project, tunnelId }}
                onClick={() => rememberKey(tunnelId, created)}
                className="text-link hover:underline"
              >
                Install commands with this key
              </Link>
            </p>
          </div>
        )
      }
    >
      <DialogField name="name">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="new-key-name">Name</FieldLabel>
            <Input
              id="new-key-name"
              placeholder="2026-q4"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error)}
            />
            {!error && <FieldDescription>After the host or the rotation it is for.</FieldDescription>}
          </Field>
        )}
      </DialogField>
      <DialogField name="expiresAt">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="new-key-expiry">Expires</FieldLabel>
            <Select value={expiry} onValueChange={(value) => setExpiry(value as typeof expiry)}>
              <SelectTrigger id="new-key-expiry" className="sm:w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {EXPIRY.map((option) => (
                  <SelectItem key={option.value} value={option.value}>
                    {option.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {!error && <FieldDescription>Fixed now. After it, no agent connects with it.</FieldDescription>}
          </Field>
        )}
      </DialogField>
    </FormDialog>
  );
}

function RevokeKeyDialog({
  org,
  project,
  tunnelId,
  tunnelKey,
  onOpenChange,
}: {
  org: string;
  project: string;
  tunnelId: string;
  tunnelKey: TunnelKey;
  onOpenChange: (open: boolean) => void;
}) {
  const [disconnect, setDisconnect] = useState(true);
  const revoke = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}/keys/{key}", {
          params: { path: { org, project, id: tunnelId, key: tunnelKey.id }, query: { disconnect } },
        }),
      ),
    {
      success:
        disconnect && tunnelKey.agents > 0
          ? `Key ${tunnelKey.name} revoked and its agents disconnected`
          : `Key ${tunnelKey.name} revoked`,
      invalidates: [keys.tunnels(org)],
      inline: true,
    },
  );
  return (
    <ConfirmDialog
      open
      onOpenChange={onOpenChange}
      title={`Revoke key ${tunnelKey.name}?`}
      description={
        tunnelKey.agents > 0
          ? "No agent can connect with it again. Agents using it now keep their sockets until they reconnect, unless you disconnect them too, which a leaked key calls for. This cannot be undone."
          : "No agent can connect with it again. No agent uses it now, so nothing drops. This cannot be undone."
      }
      action="Revoke key"
      onConfirm={() => revoke.mutateAsync(undefined)}
      body={
        tunnelKey.agents > 0 && (
          <Field orientation="horizontal">
            <Checkbox
              id="revoke-disconnect"
              checked={disconnect}
              onCheckedChange={(checked) => setDisconnect(checked === true)}
            />
            <FieldLabel htmlFor="revoke-disconnect" className="font-normal">
              {`Also disconnect the ${plural(tunnelKey.agents, "agent")} using it`}
            </FieldLabel>
          </Field>
        )
      }
    />
  );
}
