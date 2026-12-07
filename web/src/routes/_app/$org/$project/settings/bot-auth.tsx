import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { KeyRound, RefreshCw, ShieldOff } from "lucide-react";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { botAuthKeysQuery, keys } from "#/api/queries";
import { CodeBlock, CopyButton } from "#/components/app/code-block";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { Disclosure } from "#/components/app/disclosure";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";

export const Route = createFileRoute("/_app/$org/$project/settings/bot-auth")({
  staticData: { crumb: "Web Bot Auth" },
  loader: ({ context, params }) => context.queryClient.ensureQueryData(botAuthKeysQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: BotAuthSettings,
});

type SigningKey = Schemas["ProjectSigningKey"];
type SigningKeyState = Schemas["SigningKeyState"];

const KEY_STATE_TONE: Record<SigningKeyState, Tone> = {
  active: "ok",
  retiring: "warn",
  revoked: "bad",
};

function RotateKeyDialog({
  org,
  project,
  open,
  onOpenChange,
  hasActiveKey,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  hasActiveKey: boolean;
}) {
  const [gracePeriodHours, setGracePeriodHours] = useState("24");
  const [validationError, setValidationError] = useState<string>();

  const rotate = useAction(
    (body: Schemas["RotateSigningKeyRequest"]) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/rotate", {
          params: { path: { org, project } },
          body,
        }),
      ),
    {
      success: "Signing key rotated",
      invalidates: [[...keys.org(org), "projects", project, "bot-auth", "keys"]],
      inline: true,
    },
  );

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      setGracePeriodHours("24");
      setValidationError(undefined);
    }
    onOpenChange(next);
  };

  const submit = async () => {
    setValidationError(undefined);
    const hours = Number.parseInt(gracePeriodHours, 10);
    if (!Number.isFinite(hours) || hours < 1 || hours > 720) {
      setValidationError("Grace period must be between 1 and 720 hours.");
      throw new Error("Grace period must be between 1 and 720 hours.");
    }
    await rotate.mutateAsync({ gracePeriodHours: hours });
  };

  return (
    <FormDialog
      open={open}
      onOpenChange={handleOpenChange}
      title={hasActiveKey ? "Rotate signing key" : "Generate signing key"}
      description={
        hasActiveKey
          ? "Generates a new Ed25519 key for outbound checks and moves the current active key into retiring state until the grace period ends."
          : "Generates the project's first Ed25519 signing key and publishes its public JWK in the directory."
      }
      submitLabel={hasActiveKey ? "Rotate key" : "Generate key"}
      errorTitle="Key rotation failed"
      onSubmit={submit}
    >
      {validationError && <FieldError>{validationError}</FieldError>}
      <Field>
        <FieldLabel htmlFor="bot-auth-grace-hours">Overlap grace period (hours)</FieldLabel>
        <DialogField name="gracePeriodHours">
          {(error) => (
            <Input
              id="bot-auth-grace-hours"
              type="number"
              min={1}
              max={720}
              step={1}
              value={gracePeriodHours}
              aria-invalid={Boolean(error)}
              onChange={(event) => setGracePeriodHours(event.target.value)}
            />
          )}
        </DialogField>
        <FieldDescription>
          How long the previous active key stays published in <code className="font-mono type-meta">retiring</code>{" "}
          state before expiring (1–720 hours, default 24).
        </FieldDescription>
      </Field>
    </FormDialog>
  );
}

function SigningKeyRow({
  signingKey,
  canEdit,
  onRevoke,
}: {
  signingKey: SigningKey;
  canEdit: boolean;
  onRevoke: (signingKey: SigningKey) => Promise<unknown>;
}) {
  const jwkJson = JSON.stringify(signingKey.publicKeyJwk, null, 2);

  return (
    <div className="flex flex-col gap-3 px-6 py-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1 space-y-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <StatusBadge status={signingKey.state} tone={KEY_STATE_TONE[signingKey.state]} />
            <Badge variant="outline" className="font-mono type-meta font-normal text-muted-foreground">
              {signingKey.algorithm}
            </Badge>
            <div className="inline-flex min-w-0 items-center gap-1">
              <code className="truncate font-mono type-meta text-foreground" title={signingKey.keyId}>
                {signingKey.keyId}
              </code>
              <CopyButton value={signingKey.keyId} label="Copy key ID" />
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-x-4 gap-y-1 type-meta text-muted-foreground">
            <span>
              Created <Timestamp iso={signingKey.createdAt} />
            </span>
            <span>
              Expires{" "}
              {signingKey.expiresAt ? <Timestamp iso={signingKey.expiresAt} /> : <span className="text-faint">—</span>}
            </span>
            {signingKey.revokedAt && (
              <span>
                Revoked <Timestamp iso={signingKey.revokedAt} />
              </span>
            )}
          </div>
        </div>

        {canEdit && signingKey.state !== "revoked" && (
          <ConfirmDialog
            title="Revoke this signing key?"
            description="This key is immediately removed from the public directory. Targets verifying RFC 9421 signatures with this key ID will stop trusting requests signed by it."
            action="Revoke key"
            onConfirm={() => onRevoke(signingKey)}
          >
            <Button variant="ghost" size="sm" className="text-muted-foreground hover:text-destructive-foreground">
              <ShieldOff />
              Revoke
            </Button>
          </ConfirmDialog>
        )}
      </div>

      <Disclosure label="Public JWK">
        <CodeBlock code={jwkJson} language="json" label="Copy public JWK" />
      </Disclosure>
    </div>
  );
}

function BotAuthSettings() {
  const { org, project } = Route.useParams();
  const can = useRights(org);
  const mayEdit = can.project(project, "project.edit");
  const [rotateOpen, setRotateOpen] = useState(false);

  const { data } = useSuspenseQuery(botAuthKeysQuery(org, project));
  const hasActiveKey = data.items.some((item) => item.state === "active");

  const revoke = useAction(
    (signingKey: SigningKey) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/bot-auth/keys/{key_id}/revoke", {
          params: { path: { org, project, key_id: signingKey.keyId } },
        }),
      ),
    {
      success: "Signing key revoked",
      invalidates: [[...keys.org(org), "projects", project, "bot-auth", "keys"]],
      inline: true,
    },
  );

  return (
    <>
      <PageHeader
        title="Web Bot Auth"
        description="Authenticate synthetic checks to WAFs and bot-protection rules using RFC 9421 Ed25519 HTTP message signatures."
      />

      <SettingsCard
        title="Key directory"
        description={
          <>
            Configure your CDN or WAF to fetch public keys from this project&apos;s{" "}
            <code className="font-mono type-meta">/.well-known/http-message-signatures-directory</code> endpoint.
          </>
        }
      >
        <CodeBlock code={data.directoryUrl} label="Copy directory URL" wrap />
      </SettingsCard>

      <SettingsCard
        title="Signing keys"
        description="Active keys sign outbound synthetic requests. Rotating promotes a fresh Ed25519 key while keeping the previous key published during the overlap grace period."
        headerActions={
          mayEdit && (
            <Button size="sm" onClick={() => setRotateOpen(true)}>
              <RefreshCw />
              {hasActiveKey ? "Rotate key" : "Generate key"}
            </Button>
          )
        }
        list={
          data.items.length === 0 ? (
            <EmptyState
              icon={KeyRound}
              title="No signing keys yet"
              description="Generate a key to start publishing this project's public JWK in its Web Bot Auth directory."
              action={
                mayEdit && (
                  <Button size="sm" onClick={() => setRotateOpen(true)}>
                    <RefreshCw />
                    Generate key
                  </Button>
                )
              }
            />
          ) : (
            <div className="divide-y">
              {data.items.map((signingKey) => (
                <SigningKeyRow
                  key={signingKey.id}
                  signingKey={signingKey}
                  canEdit={mayEdit}
                  onRevoke={(target) => revoke.mutateAsync(target)}
                />
              ))}
            </div>
          )
        }
      />

      {mayEdit && (
        <RotateKeyDialog
          org={org}
          project={project}
          open={rotateOpen}
          onOpenChange={setRotateOpen}
          hasActiveKey={hasActiveKey}
        />
      )}
    </>
  );
}
