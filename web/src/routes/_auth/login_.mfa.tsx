import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Fingerprint } from "lucide-react";
import { z } from "zod";
import { ApiError, api, errorMessage, unwrap } from "#/api/client";
import { AuthHeader } from "#/components/app/auth-header";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Button } from "#/components/ui/button";
import { FieldGroup } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";
import { landing, remember } from "#/lib/session";
import { dismissed, getPasskey, passkeysSupported } from "#/lib/webauthn";

export const Route = createFileRoute("/_auth/login_/mfa")({
  validateSearch: z.object({ redirect: z.string().optional() }),
  head: () => ({ meta: [{ title: "Two-factor authentication · ferricheck" }] }),
  component: Challenge,
});

function Challenge() {
  const { redirect } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [expired, setExpired] = useState(false);
  const [error, setError] = useState<string>();
  const [unlocking, setUnlocking] = useState(false);
  const [canPasskey, setCanPasskey] = useState(false);
  useEffect(() => {
    setCanPasskey(passkeysSupported());
  }, []);
  async function answerWithPasskey() {
    setError(undefined);
    setUnlocking(true);
    try {
      const ceremony = await unwrap(api.POST("/api/v1/auth/mfa/passkey/options"));
      const credential = await getPasskey(ceremony.options);
      const passed = await unwrap(api.POST("/api/v1/auth/mfa/passkey", { body: { credential } }));
      const me = await unwrap(api.GET("/api/v1/me"));
      remember(queryClient, me);
      await navigate({ to: landing(me, redirect ?? passed.redirect) });
    } catch (cause) {
      setUnlocking(false);
      if (dismissed(cause)) return;
      if (cause instanceof ApiError && cause.status === 400) setExpired(true);
      else setError(errorMessage(cause));
    }
  }
  const form = useAppForm({
    defaultValues: { code: "" },
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: ({ value }) =>
        value.code.trim() ? undefined : { fields: { code: "Enter the code from your authenticator app." } },
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const passed = await unwrap(api.POST("/api/v1/auth/mfa", { body: { code: value.code.trim() } }));
        const me = await unwrap(api.GET("/api/v1/me"));
        remember(queryClient, me);
        await navigate({ to: landing(me, redirect ?? passed.redirect) });
      } catch (cause) {
        if (cause instanceof ApiError && cause.status === 400) setExpired(true);
        else if (cause instanceof ApiError && cause.status === 429)
          setError("Too many wrong codes. Sign in again to get a fresh attempt.");
        else setError(placeError(form, cause));
      }
    },
  });
  return (
    <div className="flex flex-col gap-6">
      <AuthHeader
        title="Two-factor authentication"
        description="Use a passkey, or enter the 6-digit code from your authenticator app or one of your recovery codes."
      />
      {expired ? (
        <InlineAlert tone="warn" title="This sign-in expired">
          Sign in again to get a new code prompt.
        </InlineAlert>
      ) : (
        <form
          method="post"
          noValidate
          onSubmit={(event) => {
            event.preventDefault();
            clearServerErrors(form);
            void form.handleSubmit();
          }}
        >
          <FieldGroup className="gap-5">
            {error && (
              <InlineAlert tone="bad" title="Couldn't sign in">
                {error}
              </InlineAlert>
            )}
            <form.AppField name="code">
              {(field) => (
                <field.TextField
                  label="Code"
                  autoComplete="one-time-code"
                  inputMode="text"
                  placeholder="123456"
                  autoFocus
                  className="font-mono tracking-widest"
                />
              )}
            </form.AppField>
            <div className="flex flex-col gap-2">
              <form.AppForm>
                <form.SubmitButton className="w-full">Verify</form.SubmitButton>
              </form.AppForm>
              {canPasskey && (
                <Button
                  type="button"
                  variant="outline"
                  className="w-full"
                  disabled={unlocking}
                  onClick={() => void answerWithPasskey()}
                >
                  {unlocking ? <Spinner /> : <Fingerprint />}
                  Use a passkey
                </Button>
              )}
            </div>
          </FieldGroup>
        </form>
      )}
      <p className="text-center">
        <Link to="/login" search={{ redirect }} className="text-muted-foreground underline-offset-4 hover:underline">
          Back to sign in
        </Link>
      </p>
    </div>
  );
}
