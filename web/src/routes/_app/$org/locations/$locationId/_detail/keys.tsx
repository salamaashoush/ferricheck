import { createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { KeyRound, MoreHorizontal, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationKeysQuery, locationQuery, orgQuery } from "#/api/queries";
import type { LocationKey } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { ConfirmDialog, DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { keyExpired, keySuffix, plural } from "#/components/app/locations";
import { SecretReveal } from "#/components/app/secret-reveal";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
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
import { mintsLocationKeys } from "#/lib/locations";

export const Route = createFileRoute("/_app/$org/locations/$locationId/_detail/keys")({
  loader: async ({ context, params }) => {
    const [organization, location] = await Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(locationQuery(params.org, params.locationId)),
    ]);
    // Keys belong to private locations, and only owners and admins see them.
    if (!location.private || !mintsLocationKeys(organization)) throw notFound();
  },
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
  const { org, locationId } = Route.useParams();
  const list = useQuery(locationKeysQuery(org, locationId));
  const [creating, setCreating] = useState(false);
  const [revoking, setRevoking] = useState<LocationKey>();
  const create = (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> Create key
    </Button>
  );
  return (
    <>
      <PanelToolbar description="Runners join with a key. Make one per deployment so you can revoke one without stopping the others; to rotate, create a second, roll it out, then revoke the first.">
        {(list.data?.length ?? 0) > 0 && create}
      </PanelToolbar>
      <DataTable<LocationKey>
        label="Keys"
        rows={list.data}
        loading={list.isPending}
        error={list.error}
        onRetry={() => void list.refetch()}
        rowKey={(key) => key.id}
        empty={
          <EmptyState
            icon={KeyRound}
            title="No keys yet"
            description="Create one to start runners. Every runner started with it joins this location as a runner of its own."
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
            cell: (key) => <span className="font-mono type-meta text-muted-foreground">{keySuffix(key)}</span>,
          },
          {
            id: "labels",
            header: "Labels",
            hideBelow: "lg",
            cell: (key) => (
              <span className="truncate font-mono type-meta text-muted-foreground">{key.labels.join(", ")}</span>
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
