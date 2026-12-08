import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Fingerprint, KeyRound } from "lucide-react";
import { z } from "zod";
import { ApiError, api, errorMessage, unwrap } from "#/api/client";
import { AuthHeader } from "#/components/app/auth-header";
import { useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Button } from "#/components/ui/button";
import { FieldGroup } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";
import { ProviderButtons } from "#/components/app/providers";
import { useServerMeta } from "#/lib/meta";
import { landing, remember } from "#/lib/session";
import { dismissed, getPasskey, passkeysSupported } from "#/lib/webauthn";

export const Route = createFileRoute("/_auth/login")({
  validateSearch: z.object({ redirect: z.string().optional(), error: z.string().optional() }),
  head: () => ({ meta: [{ title: "Sign in · ferricheck" }] }),
  component: Login,
});

type Failure = { title: string; message: string; sso?: boolean };

function Login() {
  const { redirect, error: providerError } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const meta = useServerMeta();
  const showSignup = meta.signup !== "invite" || meta.needsSetup;
  const [failure, setFailure] = useState<Failure | undefined>(
    providerError ? { title: "Couldn't sign in", message: providerError } : undefined,
  );
  const [finding, setFinding] = useState(false);
  const [unlocking, setUnlocking] = useState(false);
  const [canPasskey, setCanPasskey] = useState(false);
  useEffect(() => {
    setCanPasskey(passkeysSupported());
  }, []);
  const form = useAppForm({
    defaultValues: { email: "", password: "" },
    validators: {
      onSubmit: z.object({
        email: z.email("Enter your email"),
        password: z.string().min(1, "Enter your password"),
      }),
    },
    onSubmit: async ({ value }) => {
      setFailure(undefined);
      try {
        const answer = await unwrap(api.POST("/api/v1/auth/login", { body: value }));
        if ("mfaRequired" in answer) {
          await navigate({ to: "/login/mfa", search: { redirect } });
          return;
        }
        remember(queryClient, answer);
        await navigate({ to: landing(answer, redirect) });
      } catch (cause) {
        if (cause instanceof ApiError && cause.code === "sso_required") {
          setFailure({
            title: "Sign in with SSO",
            message: "Your organization signs you in through its identity provider.",
            sso: true,
          });
        } else {
          setFailure({
            title: "Couldn't sign in",
            message:
              cause instanceof ApiError && cause.status === 401 ? "Wrong email or password." : errorMessage(cause),
          });
        }
      }
    },
  });

  async function continueWithSso() {
    const email = form.getFieldValue("email").trim();
    if (!z.email().safeParse(email).success) {
      setFailure({ title: "Enter your work email", message: "Single sign-on is found by your address's domain." });
      return;
    }
    setFailure(undefined);
    setFinding(true);
    try {
      const found = await unwrap(api.POST("/api/v1/auth/sso/discover", { body: { email, redirect } }));
      window.location.assign(found.url);
    } catch (cause) {
      setFinding(false);
      setFailure({
        title: "Couldn't sign in with SSO",
        message:
          cause instanceof ApiError && cause.status === 404
            ? "No single sign-on is set up for that address."
            : errorMessage(cause),
      });
    }
  }

  async function signInWithPasskey() {
    setFailure(undefined);
    setUnlocking(true);
    try {
      const ceremony = await unwrap(api.POST("/api/v1/auth/passkey/options"));
      const credential = await getPasskey(ceremony.options);
      const me = await unwrap(api.POST("/api/v1/auth/passkey", { body: { credential } }));
      remember(queryClient, me);
      await navigate({ to: landing(me, redirect) });
    } catch (cause) {
      setUnlocking(false);
      if (dismissed(cause)) return;
      setFailure(
        cause instanceof ApiError && cause.code === "sso_required"
          ? {
              title: "Sign in with SSO",
              message: "Your organization signs you in through its identity provider.",
              sso: true,
            }
          : { title: "Couldn't sign in with a passkey", message: errorMessage(cause) },
      );
    }
  }

  return (
    <div className="flex flex-col gap-6">
      <AuthHeader
        title="Sign in to ferricheck"
        description="Welcome back. Your checks kept running while you were away."
      />
      <form
        method="post"
        onSubmit={(event) => {
          event.preventDefault();
          void form.handleSubmit();
        }}
      >
        <FieldGroup className="gap-5">
          {failure && (
            <InlineAlert tone={failure.sso ? "info" : "bad"} title={failure.title}>
              {failure.message}
            </InlineAlert>
          )}
          <ProviderButtons redirect={redirect} />
          <form.AppField name="email">
            {(field) => (
              <field.TextField
                label="Email"
                type="email"
                autoComplete="email"
                placeholder="you@company.com"
                autoFocus
              />
            )}
          </form.AppField>
          <form.AppField name="password">
            {(field) => (
              <field.PasswordField
                label="Password"
                autoComplete="current-password"
                aside={
                  meta.email ? (
                    <Link
                      to="/forgot-password"
                      className="text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                    >
                      Forgot password?
                    </Link>
                  ) : undefined
                }
              />
            )}
          </form.AppField>
          <div className="flex flex-col gap-2">
            <form.AppForm>
              <form.SubmitButton className="w-full">Sign in</form.SubmitButton>
            </form.AppForm>
            {canPasskey && (
              <Button
                type="button"
                variant="outline"
                className="w-full"
                disabled={unlocking}
                onClick={() => void signInWithPasskey()}
              >
                {unlocking ? <Spinner /> : <Fingerprint />}
                Sign in with a passkey
              </Button>
            )}
            <Button
              type="button"
              variant="outline"
              className="w-full"
              disabled={finding}
              onClick={() => void continueWithSso()}
            >
              {finding ? <Spinner /> : <KeyRound />}
              Continue with SSO
            </Button>
          </div>
        </FieldGroup>
      </form>
      {showSignup && (
        <p className="text-center text-muted-foreground">
          New to ferricheck?{" "}
          <Link
            to="/signup"
            search={{ redirect }}
            className="font-medium text-foreground underline-offset-4 hover:underline"
          >
            Create an account
          </Link>
        </p>
      )}
    </div>
  );
}
