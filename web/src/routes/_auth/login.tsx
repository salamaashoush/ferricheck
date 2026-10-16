import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { useAppForm } from "#/components/app/form";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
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
    <Card>
      <CardHeader>
        <CardTitle className="text-xl">
          <h1>Sign in</h1>
        </CardTitle>
        <CardDescription>Welcome back.</CardDescription>
      </CardHeader>
      <CardContent>
        <form
          method="post"
          onSubmit={(event) => {
            event.preventDefault();
            void form.handleSubmit();
          }}
        >
          <FieldGroup>
            {error && (
              <Alert variant="destructive">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
            <ProviderButtons redirect={redirect} />
            <form.AppField name="email">
              {(field) => <field.TextField label="Email" type="email" autoComplete="email" autoFocus />}
            </form.AppField>
            <form.AppField name="password">
              {(field) => <field.TextField label="Password" type="password" autoComplete="current-password" />}
            </form.AppField>
            <form.AppForm>
              <form.SubmitButton className="w-full">Sign in</form.SubmitButton>
            </form.AppForm>
            <div className="flex justify-between text-sm">
              <Link to="/forgot-password" className="text-muted-foreground underline-offset-4 hover:underline">
                Forgot password?
              </Link>
              <Link to="/signup" search={{ redirect }} className="underline-offset-4 hover:underline">
                Create an account
              </Link>
            </div>
          </FieldGroup>
        </form>
      </CardContent>
    </Card>
  );
}
