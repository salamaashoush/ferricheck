import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { toast } from "sonner";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { AuthHeader } from "#/components/app/auth-header";
import { useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { FieldGroup } from "#/components/ui/field";

export const Route = createFileRoute("/_auth/reset-password")({
  validateSearch: z.object({ token: z.string().default("") }),
  head: () => ({ meta: [{ title: "Choose a new password · ferricheck" }] }),
  component: ResetPassword,
});

function ResetPassword() {
  const { token } = Route.useSearch();
  const navigate = useNavigate();
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: { password: "" },
    validators: {
      onSubmit: z.object({ password: z.string().min(10, "Use at least 10 characters") }),
    },
    onSubmit: async ({ value }) => {
      try {
        await unwrap(api.POST("/api/v1/auth/reset-password", { body: { token, password: value.password } }));
        toast.success("Password changed. Sign in with the new one.");
        await navigate({ to: "/login" });
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });
  return (
    <div className="flex flex-col gap-6">
      <AuthHeader title="Choose a new password" />
      <form
        method="post"
        onSubmit={(event) => {
          event.preventDefault();
          void form.handleSubmit();
        }}
      >
        <FieldGroup className="gap-5">
          {error && (
            <InlineAlert
              tone="bad"
              title="Couldn't set the password"
              action={
                <Link to="/forgot-password" className="font-medium text-link hover:underline">
                  Request a new link
                </Link>
              }
            >
              {error}
            </InlineAlert>
          )}
          <form.AppField name="password">
            {(field) => (
              <field.TextField
                label="New password"
                type="password"
                autoComplete="new-password"
                autoFocus
                description="At least 10 characters. Every other session is signed out."
              />
            )}
          </form.AppField>
          <form.AppForm>
            <form.SubmitButton className="w-full">Set password</form.SubmitButton>
          </form.AppForm>
        </FieldGroup>
      </form>
    </div>
  );
}
