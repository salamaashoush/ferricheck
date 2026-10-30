import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MoreHorizontal, Plus, Server, Trash2 } from "lucide-react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import { keys, locationKeysQuery, locationQuery, orgQuery, runnersQuery } from "#/api/queries";
import type { LocationKey, Runner } from "#/api/queries";
import { DataTable, TableNote, aboveRowLink, rowLink } from "#/components/app/data-table";
import { ConfirmDialog, DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { isAdmin, ONLINE_RULE, RunnerMenu, RunnerStatus, load, plural } from "#/components/app/locations";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { Panel } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard } from "#/components/app/settings";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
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

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/_detail/runners")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Location", "Runners") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Runners,
});

/** Where a runner's identity came from: the key it joined with, or a token of its own. */
function origin(runner: Runner): string {
  if (!runner.registered) return "Own token";
  return runner.keyName ?? "Revoked key";
}

function Runners() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = isAdmin(organization);
  const runners = useQuery({ ...runnersQuery(org, locationId), enabled: admin && location.private });
  const active = (runners.data ?? []).filter((runner) => !runner.revokedAt);
  const online = active.filter((runner) => runner.online).length;
  const paused = active.filter((runner) => runner.pausedAt).length;
  const add = (
    <Button asChild size="sm">
      <Link to="/$org/settings/locations/$locationId/runners/new" params={{ org, locationId }}>
        Add a runner
      </Link>
    </Button>
  );
  if (!admin) {
    return (
      <Panel>
        <EmptyState
          variant="inline"
          title="Only owners and admins manage runners."
          description={`${location.runnersOnline} of ${plural(location.runnersTotal, "runner")} online.`}
        />
      </Panel>
    );
  }
  return (
    <>
      <PanelToolbar description="Each runner is a ferricheck process that joined with one of this location's keys. It connects out and takes this location's work." />
      <DataTable<Runner>
        label="Runners"
        footer={
          active.length > 0 && (
            <TableNote>
              {`${plural(active.length, "runner")}, ${online} online${paused > 0 ? `, ${paused} paused` : ""}. ${ONLINE_RULE} Runners that joined with a key are removed after 7 days offline${(runners.data?.length ?? 0) > active.length ? "; removed runners stay listed for 30 days" : ""}.`}
            </TableNote>
          )
        }
        rows={runners.data}
        loading={runners.isPending}
        error={runners.error}
        onRetry={() => void runners.refetch()}
        rowKey={(runner) => runner.id}
        empty={
          <EmptyState
            icon={Server}
            title="No runners yet"
            description="Start a runner inside your network with one of this location's keys. It connects out and takes this location's work."
            action={add}
          />
        }
        columns={[
          { id: "status", header: "Status", width: "w-40", cell: (runner) => <RunnerStatus runner={runner} /> },
          {
            id: "name",
            header: "Runner",
            grow: true,
            cell: (runner) => (
              <span className="flex min-w-0 items-center gap-2">
                <Link
                  to="/$org/settings/locations/$locationId/runners/$runnerId"
                  params={{ org, locationId, runnerId: runner.id }}
                  className={cn("truncate", rowLink, runner.revokedAt && "text-muted-foreground")}
                >
                  {runner.name}
                </Link>
                {runner.outdated && !runner.revokedAt && (
                  <Badge variant="outline" className="shrink-0">
                    Outdated
                  </Badge>
                )}
              </span>
            ),
          },
          {
            id: "key",
            header: "Key",
            hideBelow: "lg",
            cell: (runner) => <span className="truncate text-muted-foreground">{origin(runner)}</span>,
          },
          {
            id: "version",
            header: "Version",
            hideBelow: "sm",
            cell: (runner) =>
              runner.version ? (
                <span className="font-mono type-meta text-muted-foreground">v{runner.version}</span>
              ) : (
                ""
              ),
          },
          {
            id: "running",
            header: "Running",
            align: "end",
            hideBelow: "md",
            cell: (runner) =>
              runner.online ? <span className="tabular-nums">{load(runner.inFlight, runner.slots)}</span> : "",
          },
          {
            id: "seen",
            header: "Last call",
            align: "end",
            hideBelow: "md",
            cell: (runner) =>
              runner.lastSeenAt ? (
                <Timestamp iso={runner.lastSeenAt} className={cn("text-muted-foreground", aboveRowLink)} />
              ) : (
                ""
              ),
          },
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-10",
            className: aboveRowLink,
            cell: (runner) => <RunnerMenu org={org} runner={runner} />,
          },
        ]}
      />
      <Keys org={org} locationId={locationId} />
    </>
  );
}

const EXPIRY = [
  { value: "never", label: "Never" },
  { value: "30", label: "In 30 days" },
  { value: "90", label: "In 90 days" },
  { value: "365", label: "In a year" },
] as const;

function Keys({ org, locationId }: { org: string; locationId: string }) {
  const list = useQuery(locationKeysQuery(org, locationId));
  const [creating, setCreating] = useState(false);
  const [revoking, setRevoking] = useState<LocationKey>();
  return (
    <>
      <SettingsCard
        id="keys"
        title="Keys"
        description="Runners join with a key. Make one per deployment so you can revoke one without stopping the others; to rotate, create a second, roll it out, then revoke the first."
        headerActions={
          <Button size="sm" variant="outline" onClick={() => setCreating(true)}>
            <Plus /> Create key
          </Button>
        }
        list={
          <DataTable<LocationKey>
            bare
            label="Keys"
            rows={list.data}
            loading={list.isPending}
            error={list.error}
            onRetry={() => void list.refetch()}
            rowKey={(key) => key.id}
            empty={<EmptyState variant="inline" title="No keys." description="Create one to start runners." />}
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (key) => (
                  <span className="flex min-w-0 items-center gap-2">
                    <span className="truncate font-medium">{key.name}</span>
                    {key.expiresAt && new Date(key.expiresAt) <= new Date() && (
                      <Badge variant="outline" className="shrink-0">
                        Expired
                      </Badge>
                    )}
                  </span>
                ),
              },
              {
                id: "ends",
                header: "Ends in",
                hideBelow: "sm",
                cell: (key) => <span className="font-mono type-meta text-muted-foreground">…{key.lastFour}</span>,
              },
              {
                id: "labels",
                header: "Labels",
                hideBelow: "lg",
                cell: (key) => (
                  <span className="truncate font-mono type-meta text-muted-foreground">
                    {key.labels.length > 0 ? key.labels.join(", ") : ""}
                  </span>
                ),
              },
              {
                id: "runners",
                header: "Runners",
                align: "end",
                hideBelow: "sm",
                cell: (key) => <span className="tabular-nums">{key.runners}</span>,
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
                id: "created",
                header: "Created",
                align: "end",
                hideBelow: "lg",
                cell: (key) => (
                  <span className="text-muted-foreground">
                    <Timestamp iso={key.createdAt} />
                    {key.createdBy ? `, ${key.createdBy}` : ""}
                  </span>
                ),
              },
              {
                id: "actions",
                header: <span className="sr-only">Actions</span>,
                width: "w-10",
                cell: (key) => (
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
        }
      />
      <CreateKeyDialog org={org} locationId={locationId} open={creating} onOpenChange={setCreating} />
      {revoking && (
        <RevokeKeyDialog
          org={org}
          locationId={locationId}
          locationKey={revoking}
          onOpenChange={(open) => !open && setRevoking(undefined)}
        />
      )}
    </>
  );
}

function CreateKeyDialog({
  org,
  locationId,
  open,
  onOpenChange,
}: {
  org: string;
  locationId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [labels, setLabels] = useState("");
  const [expiry, setExpiry] = useState<(typeof EXPIRY)[number]["value"]>("never");
  const [created, setCreated] = useState<{ name: string; token: string }>();
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/locations/{id}/keys", {
          params: { path: { org, id: locationId } },
          body: {
            name: name.trim(),
            labels: labels
              .split(",")
              .map((label) => label.trim())
              .filter(Boolean),
            expiresAt:
              expiry === "never" ? undefined : new Date(Date.now() + Number(expiry) * 86_400_000).toISOString(),
          },
        }),
      ),
    {
      success: (made) => `Key ${made.key.name} created`,
      invalidates: [[...keys.org(org), "locations"]],
      onSuccess: (made) => setCreated({ name: made.key.name, token: made.token }),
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
          setLabels("");
          setExpiry("never");
          setCreated(undefined);
        }
      }}
      title={created ? `Key ${created.name}` : "Create a key"}
      description={
        created
          ? "Start runners with FERRICHECK_LOCATION_KEY set to it. Copy it now; it is not shown again."
          : "Any number of runners can start with one key; each joins as a runner of its own."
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
          <SecretReveal
            title={`Key ${created.name}`}
            value={created.token}
            hint="Store it as a secret wherever runners start."
          />
        )
      }
    >
      <DialogField name="name">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="new-key-name">Name</FieldLabel>
            <Input
              id="new-key-name"
              placeholder="k8s-prod"
              value={name}
              onChange={(e) => setName(e.target.value)}
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error)}
            />
            {!error && <FieldDescription>After the deployment that uses it.</FieldDescription>}
          </Field>
        )}
      </DialogField>
      <DialogField name="labels">
        {(error) => (
          <Field data-invalid={error ? true : undefined}>
            <FieldLabel htmlFor="new-key-labels">Labels</FieldLabel>
            <Input
              id="new-key-labels"
              placeholder="gpu, region:eu"
              value={labels}
              onChange={(e) => setLabels(e.target.value)}
              autoComplete="off"
              spellCheck={false}
              className="font-mono"
              aria-invalid={Boolean(error)}
            />
            {!error && (
              <FieldDescription>Optional. Every runner that joins with the key carries them.</FieldDescription>
            )}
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
            {!error && (
              <FieldDescription>
                Fixed now. After it, no runner joins with it; joined ones keep working.
              </FieldDescription>
            )}
          </Field>
        )}
      </DialogField>
    </FormDialog>
  );
}

function RevokeKeyDialog({
  org,
  locationId,
  locationKey,
  onOpenChange,
}: {
  org: string;
  locationId: string;
  locationKey: LocationKey;
  onOpenChange: (open: boolean) => void;
}) {
  const [disconnect, setDisconnect] = useState(true);
  const revoke = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/locations/{id}/keys/{key}", {
          params: { path: { org, id: locationId, key: locationKey.id }, query: { disconnect } },
        }),
      ),
    {
      success:
        disconnect && locationKey.runners > 0
          ? `Key ${locationKey.name} revoked and its runners removed`
          : `Key ${locationKey.name} revoked`,
      invalidates: [[...keys.org(org), "locations"]],
      inline: true,
    },
  );
  const joined = plural(locationKey.runners, "runner");
  return (
    <ConfirmDialog
      open
      onOpenChange={onOpenChange}
      title={`Revoke key ${locationKey.name}?`}
      description="No runner can join with it again. Runners that already joined keep working unless you remove them too, which a leaked key calls for. This cannot be undone."
      action="Revoke key"
      onConfirm={() => revoke.mutateAsync(undefined)}
      body={
        locationKey.runners > 0 && (
          <Field orientation="horizontal">
            <Checkbox
              id="revoke-disconnect"
              checked={disconnect}
              onCheckedChange={(checked) => setDisconnect(checked === true)}
            />
            <FieldLabel htmlFor="revoke-disconnect" className="font-normal">
              {`Also remove the ${joined} that joined with it`}
            </FieldLabel>
          </Field>
        )
      }
    />
  );
}
