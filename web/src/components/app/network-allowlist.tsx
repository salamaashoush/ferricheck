import { useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { ApiError, api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import { ConfirmDialog, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { SecretReveal } from "#/components/app/secret-reveal";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";

type Settings = Schemas["NetworkSettings"];
type Entry = Schemas["AllowedNetwork"];

/**
 * The organization's network allowlist, editable: the address this
 * request came from and whether the list admits it, the entries, and for
 * an owner the recovery code. Saving a list that leaves the editor out
 * asks first.
 */
export function NetworkAllowlist({ org, settings, owner }: { org: string; settings: Settings; owner: boolean }) {
  const { draft, setDraft, dirty, commit } = useDraft<Entry[]>(settings.entries);
  const [outside, setOutside] = useState<string>();
  const [code, setCode] = useState<string>();
  const save = useAction(
    (confirm: boolean) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/network", {
          params: { path: { org } },
          body: {
            entries: draft.filter((entry) => entry.cidr.trim()).map((entry) => ({ ...entry, cidr: entry.cidr.trim() })),
            confirm,
          },
        }),
      ),
    {
      success: "Network allowlist saved",
      invalidates: [[...keys.org(org), "network"]],
      inline: true,
      onSuccess: (saved) => {
        commit(saved.entries);
        if (saved.recoveryCode) setCode(saved.recoveryCode);
      },
    },
  );
  const issue = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/network/recovery-code", { params: { path: { org } } })),
    {
      invalidates: [
        [...keys.org(org), "network"],
        [...keys.org(org), "detail"],
      ],
      onSuccess: (issued) => setCode(issued.code),
    },
  );
  const submit = async (confirm: boolean) => {
    try {
      await save.mutateAsync(confirm);
    } catch (error) {
      if (error instanceof ApiError && error.status === 409 && error.field !== "recoveryCode" && !confirm)
        setOutside(error.message);
    }
  };
  const update = (at: number, change: Partial<Entry>) =>
    setDraft(draft.map((entry, index) => (index === at ? { ...entry, ...change } : entry)));
  const full = draft.length >= settings.maxEntries;
  return (
    <>
      <SettingsCard
        id="allowlist"
        title="Allowed networks"
        description="Addresses and ranges, IPv4 or IPv6 in CIDR notation, your members, API keys, agents and SCIM may reach the organization from. With none listed, every address is admitted."
        hint={
          settings.yourAddress
            ? `You are at ${settings.yourAddress}, ${settings.youAreInside ? "which the list admits" : "outside the list"}. Up to ${settings.maxEntries} entries.`
            : `Up to ${settings.maxEntries} entries.`
        }
        save={{ dirty, pending: save.isPending, onSave: () => void submit(false) }}
        error={outside ? undefined : save.error}
        errorTitle="Allowlist not saved"
        actions={
          owner && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => issue.mutate(undefined)}
              disabled={issue.isPending}
            >
              {settings.youHoldRecoveryCode ? "Replace your recovery code" : "Get a recovery code"}
            </Button>
          )
        }
      >
        <div className="flex flex-col gap-2">
          {draft.length === 0 && (
            <p className="text-muted-foreground">
              Every address is admitted. Add your office and VPN ranges to limit it.
            </p>
          )}
          {draft.map((entry, at) => (
            <div key={at} className="flex items-center gap-2">
              <Input
                aria-label={`Network ${at + 1}`}
                className="font-mono sm:w-64"
                placeholder="203.0.113.0/24"
                autoComplete="off"
                spellCheck={false}
                value={entry.cidr}
                onChange={(e) => update(at, { cidr: e.target.value })}
              />
              <Input
                aria-label={`Note for network ${at + 1}`}
                placeholder="Office"
                value={entry.note ?? ""}
                onChange={(e) => update(at, { note: e.target.value })}
              />
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={`Remove network ${at + 1}`}
                onClick={() => setDraft(draft.filter((_, index) => index !== at))}
              >
                <Trash2 />
              </Button>
            </div>
          ))}
          <div>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={full}
              onClick={() => setDraft([...draft, { cidr: settings.yourAddress ?? "", note: "" }])}
            >
              <Plus /> {draft.length === 0 && settings.yourAddress ? "Add where you are" : "Add network"}
            </Button>
          </div>
          {owner && !settings.recoveryCodeIssued && settings.entries.length > 0 && (
            <InlineAlert
              tone="warn"
              title="No owner holds a recovery code."
              action={
                <Button size="sm" variant="outline" onClick={() => issue.mutate(undefined)} disabled={issue.isPending}>
                  Get a recovery code
                </Button>
              }
            >
              Take one, and keep it outside the networks listed, so an owner can reopen this page if the list shuts
              everyone out.
            </InlineAlert>
          )}
          {!owner && !settings.recoveryCodeIssued && (
            <InlineAlert tone="info" title="An owner takes a recovery code first.">
              A list naming any network is saved only while an owner holds a recovery code, so the list can never shut
              every owner out for good.
            </InlineAlert>
          )}
        </div>
      </SettingsCard>
      <ConfirmDialog
        open={outside !== undefined}
        onOpenChange={(open) => !open && setOutside(undefined)}
        title="Save a list that leaves you out?"
        description={`${outside ?? ""} Your access from here ends as soon as it is saved.`}
        action="Save and lose access"
        destructive
        onConfirm={async () => {
          setOutside(undefined);
          await submit(true);
        }}
      />
      <FormDialog
        open={code !== undefined}
        onOpenChange={(open) => !open && setCode(undefined)}
        title="Your recovery code"
        description="If the list ever shuts every owner out, sign in from anywhere and redeem this at /network-recovery: it opens this page alone, for 15 minutes, and every owner is told."
        submitLabel="Done"
        onSubmit={() => {
          setCode(undefined);
          return KEEP_OPEN;
        }}
        result={
          code && (
            <SecretReveal title="Recovery code" value={code} hint="Shown once. Keep it outside the networks listed." />
          )
        }
      >
        {null}
      </FormDialog>
    </>
  );
}
