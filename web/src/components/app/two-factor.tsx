import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ShieldCheck } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { meQuery, mfaQuery, sessionsQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { SettingsCard } from "#/components/app/settings";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Skeleton } from "#/components/ui/skeleton";

function CodeInput({
  id,
  value,
  onChange,
  label = "Code",
  description,
}: {
  id: string;
  value: string;
  onChange: (v: string) => void;
  label?: string;
  description?: string;
}) {
  return (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <Input
        id={id}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        autoComplete="one-time-code"
        placeholder="123456"
        className="max-w-48 font-mono tracking-widest"
      />
      {description && <FieldDescription>{description}</FieldDescription>}
    </Field>
  );
}

function RecoveryCodes({ codes }: { codes: string[] }) {
  return (
    <div role="status" className="rounded-lg border border-l-[3px] border-l-warn bg-card p-4">
      <div className="font-medium">Store these recovery codes now</div>
      <p className="text-muted-foreground">
        Each one signs you in once if you lose your phone. They are not shown again.
      </p>
      <CodeBlock className="mt-3" code={codes.join("\n")} label="Copy recovery codes" />
    </div>
  );
}

/** Enrolling, and later managing, an authenticator app for this account. */
export function TwoFactor({ hasPassword }: { hasPassword: boolean }) {
  const status = useQuery(mfaQuery);
  const [password, setPassword] = useState("");
  const [setup, setSetup] = useState<Schemas["TotpSetup"]>();
  const [code, setCode] = useState("");
  const [codes, setCodes] = useState<string[]>();
  const invalidates = [mfaQuery.queryKey, meQuery.queryKey, sessionsQuery.queryKey];

  const start = useAction(() => unwrap(api.POST("/api/v1/me/mfa/totp", { body: { password } })), {
    onSuccess: (started) => {
      setSetup(started);
      setPassword("");
      setCodes(undefined);
    },
    inline: true,
  });
  const confirm = useAction(() => unwrap(api.POST("/api/v1/me/mfa/totp/confirm", { body: { code } })), {
    success: "Two-factor authentication is on; other sessions were signed out",
    invalidates,
    onSuccess: (confirmed) => {
      setCodes(confirmed.recoveryCodes);
      setSetup(undefined);
      setCode("");
    },
    inline: true,
  });
  const regenerate = useAction(() => unwrap(api.POST("/api/v1/me/mfa/recovery-codes", { body: { code } })), {
    success: "New recovery codes; the old ones no longer work",
    invalidates,
    onSuccess: (fresh) => {
      setCodes(fresh.recoveryCodes);
      setCode("");
    },
    inline: true,
  });
  const disable = useAction(() => unwrap(api.DELETE("/api/v1/me/mfa/totp", { body: { code } })), {
    success: "Two-factor authentication is off",
    invalidates,
    onSuccess: () => {
      setCode("");
      setCodes(undefined);
    },
    inline: true,
  });

  const description = "A code from an authenticator app, asked for after your password or GitHub and Google sign-in.";
  if (status.isPending) {
    return (
      <SettingsCard title="Two-factor authentication" description={description}>
        <Skeleton className="h-8 w-64" />
      </SettingsCard>
    );
  }
  if (status.error || !status.data) {
    return (
      <SettingsCard title="Two-factor authentication" description={description}>
        <InlineAlert tone="bad" title="Couldn't load your settings" />
      </SettingsCard>
    );
  }
  const mfa = status.data;
  const required =
    mfa.requiredBy.length > 0 ? (
      <InlineAlert tone="info" title={`Required by ${mfa.requiredBy.join(", ")}`}>
        {mfa.enabled
          ? "It stays on while an organization you belong to requires it."
          : "Turn it on to keep using those organizations."}
      </InlineAlert>
    ) : null;

  if (mfa.enabled) {
    return (
      <SettingsCard
        title="Two-factor authentication"
        description={description}
        actions={
          <>
            <Button
              size="sm"
              variant="outline"
              disabled={!code.trim() || regenerate.isPending}
              onClick={() => regenerate.mutate(undefined)}
            >
              Regenerate recovery codes
            </Button>
            {mfa.requiredBy.length === 0 && (
              <Button
                size="sm"
                variant="destructive"
                disabled={!code.trim() || disable.isPending}
                onClick={() => disable.mutate(undefined)}
              >
                Turn off
              </Button>
            )}
          </>
        }
      >
        {required}
        <ActionError action={regenerate} title="Recovery codes not made" />
        <ActionError action={disable} title="Two-factor authentication not turned off" />
        {codes && <RecoveryCodes codes={codes} />}
        <div className="flex items-center gap-2.5">
          <ShieldCheck aria-hidden className="size-4 text-ok-foreground" />
          <span className="font-medium">On</span>
          <span className="text-muted-foreground">{mfa.recoveryCodesLeft} of 10 recovery codes left</span>
        </div>
        <CodeInput
          id="mfa-manage-code"
          value={code}
          onChange={setCode}
          label="Current code or a recovery code"
          description="Needed to make new recovery codes or turn this off."
        />
      </SettingsCard>
    );
  }

  if (setup) {
    return (
      <SettingsCard
        title="Two-factor authentication"
        description="Scan the code with your authenticator app, then enter the code it shows."
        actions={
          <>
            <Button size="sm" variant="ghost" onClick={() => setSetup(undefined)}>
              Cancel
            </Button>
            <Button size="sm" disabled={!code.trim() || confirm.isPending} onClick={() => confirm.mutate(undefined)}>
              Turn on
            </Button>
          </>
        }
      >
        <ActionError action={confirm} title="Two-factor authentication not turned on" />
        <div className="flex flex-col gap-4 sm:flex-row sm:items-start">
          {setup.qr && (
            <img
              src={setup.qr}
              alt="QR code for your authenticator app"
              width={160}
              height={160}
              className="size-40 shrink-0 rounded-md border bg-white p-1"
            />
          )}
          <div className="flex min-w-0 flex-col gap-1.5">
            <span className="type-label text-faint">Can't scan? Enter this key</span>
            <CodeBlock code={setup.secret} wrap label="Copy key" />
            <FieldDescription>Time-based, 6 digits, every 30 seconds.</FieldDescription>
          </div>
        </div>
        <CodeInput id="mfa-confirm-code" value={code} onChange={setCode} />
      </SettingsCard>
    );
  }

  return (
    <SettingsCard
      title="Two-factor authentication"
      description={description}
      actions={
        <Button
          size="sm"
          disabled={(hasPassword && !password) || start.isPending}
          onClick={() => start.mutate(undefined)}
        >
          Set up
        </Button>
      }
    >
      {required}
      <ActionError action={start} title="Set-up not started" />
      {codes && <RecoveryCodes codes={codes} />}
      <p className="text-muted-foreground">Off. Anyone with your password can sign in.</p>
      {hasPassword && (
        <Field>
          <FieldLabel htmlFor="mfa-password">Password</FieldLabel>
          <Input
            id="mfa-password"
            type="password"
            autoComplete="current-password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            className="max-w-sm"
          />
          <FieldDescription>Confirms it is you before an authenticator is tied to the account.</FieldDescription>
        </Field>
      )}
    </SettingsCard>
  );
}
