import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Fingerprint, KeyRound, Pencil, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { mfaQuery, passkeysQuery, sessionsQuery } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { SettingsCard } from "#/components/app/settings";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { createPasskey, getPasskey, passkeysSupported } from "#/lib/webauthn";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

type Passkey = Schemas["PasskeyView"];

const invalidates = [passkeysQuery.queryKey, mfaQuery.queryKey, sessionsQuery.queryKey];

/** The account's passkeys: each a second factor, and a way to sign in without an address. */
export function Passkeys({ hasPassword }: { hasPassword: boolean }) {
  const { data: passkeys } = useSuspenseQuery(passkeysQuery);
  const [adding, setAdding] = useState(false);
  const [renaming, setRenaming] = useState<Passkey>();
  const [removing, setRemoving] = useState<Passkey>();
  return (
    <>
      <SettingsCard
        id="passkeys"
        title="Passkeys"
        description="Sign in with your fingerprint, face or device PIN, without typing an address. Each passkey verifies you on the device, so it is a second factor too."
        headerActions={
          passkeysSupported() && (
            <Button size="sm" onClick={() => setAdding(true)}>
              <Fingerprint /> Add a passkey
            </Button>
          )
        }
        list={
          <DataTable
            bare
            label="Passkeys"
            rows={passkeys}
            rowKey={(passkey) => passkey.id}
            empty={
              <EmptyState
                icon={KeyRound}
                variant="inline"
                title="No passkeys yet."
                description="Add one on each device you sign in from."
              />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (passkey) => <span className="truncate font-medium">{passkey.name}</span>,
              },
              {
                id: "added",
                header: "Added",
                hideBelow: "md",
                cell: (passkey) => <Timestamp iso={passkey.createdAt} className="text-muted-foreground" />,
              },
              {
                id: "used",
                header: "Last used",
                align: "end",
                cell: (passkey) =>
                  passkey.lastUsedAt ? (
                    <Timestamp iso={passkey.lastUsedAt} className="text-muted-foreground" />
                  ) : (
                    <span className="text-faint">Never</span>
                  ),
              },
              {
                id: "actions",
                header: <span className="sr-only">Actions</span>,
                width: "w-20",
                cell: (passkey) => (
                  <span className="flex justify-end gap-1">
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      aria-label={`Rename ${passkey.name}`}
                      onClick={() => setRenaming(passkey)}
                    >
                      <Pencil />
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      aria-label={`Remove ${passkey.name}`}
                      onClick={() => setRemoving(passkey)}
                    >
                      <Trash2 />
                    </Button>
                  </span>
                ),
              },
            ]}
          />
        }
      />
      <AddPasskeyDialog open={adding} onOpenChange={setAdding} hasPassword={hasPassword} />
      {renaming && <RenameDialog passkey={renaming} onOpenChange={(open) => !open && setRenaming(undefined)} />}
      {removing && <RemoveDialog passkey={removing} onOpenChange={(open) => !open && setRemoving(undefined)} />}
    </>
  );
}

/**
 * Removing a passkey takes the proof turning off the authenticator app
 * does: one of your passkeys verifying you, or a code.
 */
function RemoveDialog({ passkey, onOpenChange }: { passkey: Passkey; onOpenChange: (open: boolean) => void }) {
  const [code, setCode] = useState("");
  const remove = useAction(
    async () => {
      const path = { params: { path: { id: passkey.id } } };
      if (code.trim()) {
        return unwrap(api.DELETE("/api/v1/me/passkeys/{id}", { ...path, body: { code: code.trim() } }));
      }
      const ceremony = await unwrap(api.POST("/api/v1/me/passkeys/verify/options"));
      const credential = await getPasskey(ceremony.options);
      return unwrap(
        api.DELETE("/api/v1/me/passkeys/{id}", {
          ...path,
          body: { ceremonyId: ceremony.ceremonyId ?? "", credential },
        }),
      );
    },
    { success: "Passkey removed", invalidates, inline: true },
  );
  return (
    <FormDialog
      open
      onOpenChange={onOpenChange}
      title={`Remove ${passkey.name}?`}
      description="It no longer signs you in; the device keeps it until you delete it there too. Confirm it is you with one of your passkeys, or enter a code instead."
      submitLabel="Remove passkey"
      destructive
      errorTitle="Passkey not removed"
      onSubmit={() => remove.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="passkey-remove-code">Code instead (optional)</FieldLabel>
        <DialogField
          name="code"
          description="From your authenticator app, or one of your recovery codes. Leave empty to use a passkey."
        >
          {(error) => (
            <Input
              id="passkey-remove-code"
              autoComplete="one-time-code"
              inputMode="text"
              aria-invalid={Boolean(error) || undefined}
              value={code}
              onChange={(e) => setCode(e.target.value)}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function guessName(): string {
  if (typeof navigator === "undefined") return "Passkey";
  const agent = navigator.userAgent;
  const platform = /iPhone|iPad/.test(agent)
    ? "iPhone"
    : /Android/.test(agent)
      ? "Android"
      : /Mac/.test(agent)
        ? "Mac"
        : /Windows/.test(agent)
          ? "Windows"
          : /Linux/.test(agent)
            ? "Linux"
            : "This device";
  return platform;
}

function AddPasskeyDialog({
  open,
  onOpenChange,
  hasPassword,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  hasPassword: boolean;
}) {
  const [name, setName] = useState(guessName);
  const [password, setPassword] = useState("");
  const add = useAction(
    async () => {
      const ceremony = await unwrap(api.POST("/api/v1/me/passkeys/options", { body: { password } }));
      const credential = await createPasskey(ceremony.options);
      return unwrap(
        api.POST("/api/v1/me/passkeys", {
          body: { ceremonyId: ceremony.ceremonyId ?? "", name, credential },
        }),
      );
    },
    {
      success: (added) => `${added.name} added`,
      invalidates,
      inline: true,
      onSuccess: () => setPassword(""),
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setPassword("");
      }}
      title="Add a passkey"
      description="Your browser asks the device to make one and verify you. Name it after where it lives."
      submitLabel="Add passkey"
      errorTitle="Passkey not added"
      submitDisabled={!name.trim() || (hasPassword && !password)}
      onSubmit={() => add.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="passkey-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="passkey-name"
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          )}
        </DialogField>
      </Field>
      {hasPassword && (
        <Field>
          <FieldLabel htmlFor="passkey-password">Password</FieldLabel>
          <DialogField name="password" description="So a session left open cannot add someone else's device.">
            {(error) => (
              <Input
                id="passkey-password"
                type="password"
                autoComplete="current-password"
                aria-invalid={Boolean(error) || undefined}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            )}
          </DialogField>
        </Field>
      )}
    </FormDialog>
  );
}

function RenameDialog({ passkey, onOpenChange }: { passkey: Passkey; onOpenChange: (open: boolean) => void }) {
  const [name, setName] = useState(passkey.name);
  const rename = useAction(
    () => unwrap(api.PATCH("/api/v1/me/passkeys/{id}", { params: { path: { id: passkey.id } }, body: { name } })),
    { success: "Passkey renamed", invalidates, inline: true },
  );
  return (
    <FormDialog
      open
      onOpenChange={onOpenChange}
      title={`Rename ${passkey.name}`}
      submitLabel="Save name"
      errorTitle="Passkey not renamed"
      submitDisabled={!name.trim()}
      onSubmit={() => rename.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="passkey-rename">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="passkey-rename"
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
              value={name}
              onChange={(e) => setName(e.target.value)}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}
