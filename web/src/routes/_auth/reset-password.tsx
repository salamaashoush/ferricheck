import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { toast } from "sonner";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { useAppForm } from "#/components/app/form";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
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
    <Card>
      <CardHeader>
        <CardTitle className="text-xl">
          <h1>Choose a new password</h1>
        </CardTitle>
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
                <AlertDescription>
                  {error}{" "}
                  <Link to="/forgot-password" className="underline">
                    Request a new link.
                  </Link>
                </AlertDescription>
              </Alert>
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
      </CardContent>
    </Card>
  );
}
