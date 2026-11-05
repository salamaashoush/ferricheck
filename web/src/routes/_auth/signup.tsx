import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { AuthHeader } from "#/components/app/auth-header";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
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
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: invitation ? schema : schema.extend({ organization: z.string().trim().min(2, "Name your team") }),
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      clearServerErrors(form);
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
        // A new organization names its first project before anything else.
        const created = invitation ? undefined : me.organizations[0];
        await navigate(
          created ? { to: "/onboarding/$org", params: { org: created.slug } } : { to: landing(me, redirect) },
        );
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  return (
    <div className="flex flex-col gap-6">
      <AuthHeader
        title={invitation ? "Join your team" : "Start monitoring in minutes"}
        description={
          invitation
            ? "Create your account with the address the invitation was sent to."
            : "Free for up to 20 checks. No credit card needed."
        }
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
            <InlineAlert tone="bad" title="Couldn't create the account">
              {error}
            </InlineAlert>
          )}
          <ProviderButtons redirect={redirect} />
          <form.AppField name="name">
            {(field) => <field.TextField label="Name" autoComplete="name" placeholder="Ada Lovelace" autoFocus />}
          </form.AppField>
          <form.AppField name="email">
            {(field) => (
              <field.TextField label="Email" type="email" autoComplete="email" placeholder="you@company.com" />
            )}
          </form.AppField>
          <form.AppField name="password">
            {(field) => (
              <field.PasswordField label="Password" autoComplete="new-password" description="At least 10 characters." />
            )}
          </form.AppField>
          {!invitation && (
            <form.AppField name="organization">
              {(field) => (
                <field.TextField
                  label="Team name"
                  placeholder="Acme"
                  autoComplete="organization"
                  description="You can rename it later."
                />
              )}
            </form.AppField>
          )}
          <form.AppForm>
            <form.SubmitButton className="w-full">Create account</form.SubmitButton>
          </form.AppForm>
        </FieldGroup>
      </form>
      <p className="text-center text-muted-foreground">
        Already have an account?{" "}
        <Link
          to="/login"
          search={{ redirect }}
          className="font-medium text-foreground underline-offset-4 hover:underline"
        >
          Sign in
        </Link>
      </p>
    </div>
  );
}
