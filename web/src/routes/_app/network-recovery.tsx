import { createFileRoute } from "@tanstack/react-router";
import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { ApiError, api, errorMessage, unwrap } from "#/api/client";
import { networkQuery } from "#/api/queries";
import { AuthFrame } from "#/components/app/auth-frame";
import { AuthHeader } from "#/components/app/auth-header";
import { InlineAlert } from "#/components/app/inline-alert";
import { NetworkAllowlist } from "#/components/app/network-allowlist";
import { Page } from "#/components/app/page";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { SecretReveal } from "#/components/app/secret-reveal";
import { Spinner } from "#/components/ui/spinner";

export const Route = createFileRoute("/_app/network-recovery")({
  validateSearch: z.object({ org: z.string().optional() }),
  head: () => ({ meta: [{ title: "Network recovery · ferricheck" }] }),
  component: NetworkRecovery,
});

/**
 * Where an owner the network allowlist shuts out redeems the
 * organization's recovery code: the code opens the allowlist, and nothing
 * else, to this session for 15 minutes, and the list is edited right here.
 */
function NetworkRecovery() {
  const { org: given } = Route.useSearch();
  const [org, setOrg] = useState(given ?? "");
  const [code, setCode] = useState("");
  const [opened, setOpened] = useState<string>();
  const [replacement, setReplacement] = useState<string>();
  const [saved, setSaved] = useState(false);
  const redeem = useMutation({
    mutationFn: () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/network/recover", {
          params: { path: { org: org.trim() } },
          body: { code: code.trim() },
        }),
      ),
    onSuccess: (pass) => {
      setOpened(pass.expiresAt);
      setReplacement(pass.recoveryCode);
    },
  });
  const settings = useQuery({ ...networkQuery(org.trim()), enabled: opened !== undefined });
  if (opened) {
    return (
      <Page>
        <div className="mx-auto flex max-w-3xl flex-col gap-6">
          <AuthHeader
            title={`Network allowlist of ${org.trim()}`}
            description={`Until ${new Date(opened).toLocaleTimeString()}, this session may read and save the list, and nothing else of the organization. Add where you are, and save.`}
          />
          {/* The spent code's replacement shows the moment it is issued, and stays
              until the owner says it is kept: it is shown this once. */}
          {replacement && !saved && (
            <div className="flex flex-col gap-3">
              <SecretReveal
                title="Your new recovery code"
                value={replacement}
                hint="The code you used is spent; this one replaces it. Shown once. Keep it outside the networks listed."
              />
              <div>
                <Button variant="outline" onClick={() => setSaved(true)}>
                  I have saved it
                </Button>
              </div>
            </div>
          )}
          {settings.data ? (
            <NetworkAllowlist org={org.trim()} settings={settings.data} owner />
          ) : settings.error ? (
            <InlineAlert tone="bad" title="The allowlist did not load">
              {errorMessage(settings.error)}
            </InlineAlert>
          ) : (
            <Spinner />
          )}
        </div>
      </Page>
    );
  }
  const onCode = redeem.error instanceof ApiError && redeem.error.status === 403;
  return (
    <AuthFrame wide>
      <form
        className="flex flex-col gap-6"
        onSubmit={(event) => {
          event.preventDefault();
          redeem.mutate();
        }}
      >
        <AuthHeader
          title="Reopen the network allowlist"
          description="For an owner the organization's network allowlist shuts out. The recovery code opens the allowlist alone, for 15 minutes, and every owner is told."
        />
        {redeem.error && !onCode && (
          <InlineAlert tone="bad" title="Not reopened">
            {errorMessage(redeem.error)}
          </InlineAlert>
        )}
        <Field>
          <FieldLabel htmlFor="recovery-org">Organization</FieldLabel>
          <Input
            id="recovery-org"
            value={org}
            onChange={(event) => setOrg(event.target.value)}
            placeholder="acme"
            autoComplete="off"
            spellCheck={false}
          />
          <FieldDescription>Its slug, as in its address.</FieldDescription>
        </Field>
        <Field data-invalid={onCode || undefined}>
          <FieldLabel htmlFor="recovery-code">Recovery code</FieldLabel>
          <Input
            id="recovery-code"
            value={code}
            onChange={(event) => setCode(event.target.value)}
            placeholder="fcn_..."
            autoComplete="off"
            spellCheck={false}
            className="font-mono"
            aria-invalid={onCode || undefined}
          />
          {onCode && <FieldError>{errorMessage(redeem.error)}</FieldError>}
        </Field>
        <Button type="submit" disabled={!org.trim() || !code.trim() || redeem.isPending}>
          {redeem.isPending && <Spinner />} Reopen the allowlist
        </Button>
      </form>
    </AuthFrame>
  );
}
