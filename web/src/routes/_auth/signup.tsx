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

export const Route = createFileRoute("/_auth/signup")({
  validateSearch: z.object({ redirect: z.string().optional(), invitation: z.string().optional() }),
  head: () => ({ meta: [{ title: "Create an account · ferricheck" }] }),
  component: Signup,
});

const schema = z.object({
  name: z.string().trim().min(1, "Enter your name"),
  email: z.email("Enter a valid email"),
  password: z.string().min(10, "Use at least 10 characters"),
  organization: z.string(),
});

function Signup() {
  const { redirect, invitation } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: { name: "", email: "", password: "", organization: "" },
    validators: {
      onSubmit: invitation
        ? schema
        : schema.extend({ organization: z.string().trim().min(2, "Name your organization") }),
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const me = await unwrap(
          api.POST("/api/v1/auth/signup", {
            body: {
              ...value,
              organization: invitation ? null : value.organization,
              invitation: invitation ?? null,
            },
          }),
        );
        remember(queryClient, me);
        await navigate({ to: landing(me, redirect) });
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-xl">
          <h1>{invitation ? "Join your team" : "Create your account"}</h1>
        </CardTitle>
        <CardDescription>
          {invitation
            ? "Set up your account to accept the invitation."
            : "Monitor your first site in a couple of minutes."}
        </CardDescription>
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
            <form.AppField name="name">
              {(field) => <field.TextField label="Name" autoComplete="name" autoFocus />}
            </form.AppField>
            <form.AppField name="email">
              {(field) => <field.TextField label="Work email" type="email" autoComplete="email" />}
            </form.AppField>
            <form.AppField name="password">
              {(field) => (
                <field.TextField
                  label="Password"
                  type="password"
                  autoComplete="new-password"
                  description="At least 10 characters."
                />
              )}
            </form.AppField>
            {!invitation && (
              <form.AppField name="organization">
                {(field) => (
                  <field.TextField label="Organization" placeholder="Acme Inc." autoComplete="organization" />
                )}
              </form.AppField>
            )}
            <form.AppForm>
              <form.SubmitButton className="w-full">Create account</form.SubmitButton>
            </form.AppForm>
            <p className="text-center text-sm text-muted-foreground">
              Already have an account?{" "}
              <Link to="/login" search={{ redirect }} className="text-foreground underline-offset-4 hover:underline">
                Sign in
              </Link>
            </p>
          </FieldGroup>
        </form>
      </CardContent>
    </Card>
  );
}
