import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { AuthHeader } from "#/components/app/auth-header";
import { useAppForm } from "#/components/app/form";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { FieldGroup } from "#/components/ui/field";
import { ProviderButtons } from "#/components/app/providers";
import { landing, remember } from "#/lib/session";

export const Route = createFileRoute("/_auth/login")({
  validateSearch: z.object({ redirect: z.string().optional(), error: z.string().optional() }),
  head: () => ({ meta: [{ title: "Sign in · ferricheck" }] }),
  component: Login,
});

function Login() {
  const { redirect, error: providerError } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [error, setError] = useState<string | undefined>(providerError);
  const form = useAppForm({
    defaultValues: { email: "", password: "" },
    validators: {
      onSubmit: z.object({
        email: z.email("Enter your email"),
        password: z.string().min(1, "Enter your password"),
      }),
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const me = await unwrap(api.POST("/api/v1/auth/login", { body: value }));
        remember(queryClient, me);
        await navigate({ to: landing(me, redirect) });
      } catch (cause) {
        setError(errorMessage(cause) === "authentication required" ? "Wrong email or password" : errorMessage(cause));
      }
    },
  });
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
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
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
                  <Link
                    to="/forgot-password"
                    className="text-sm text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
                  >
                    Forgot password?
                  </Link>
                }
              />
            )}
          </form.AppField>
          <form.AppForm>
            <form.SubmitButton className="w-full">Sign in</form.SubmitButton>
          </form.AppForm>
        </FieldGroup>
      </form>
      <p className="text-center text-sm text-muted-foreground">
        New to ferricheck?{" "}
        <Link
          to="/signup"
          search={{ redirect }}
          className="font-medium text-foreground underline-offset-4 hover:underline"
        >
          Create an account
        </Link>
      </p>
    </div>
  );
}
