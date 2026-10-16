import { Link, createFileRoute } from "@tanstack/react-router";
import { useState } from "react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { useAppForm } from "#/components/app/form";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { FieldGroup } from "#/components/ui/field";

export const Route = createFileRoute("/_auth/forgot-password")({
  head: () => ({ meta: [{ title: "Reset your password · ferricheck" }] }),
  component: ForgotPassword,
});

function ForgotPassword() {
  const [sent, setSent] = useState(false);
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: { email: "" },
    validators: { onSubmit: z.object({ email: z.email("Enter your email") }) },
    onSubmit: async ({ value }) => {
      try {
        await unwrap(api.POST("/api/v1/auth/forgot-password", { body: value }));
        setSent(true);
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-xl">
          <h1>Reset your password</h1>
        </CardTitle>
        <CardDescription>We will email you a link to choose a new one.</CardDescription>
      </CardHeader>
      <CardContent>
        {sent ? (
          <Alert>
            <AlertDescription>
              If that address has an account, a reset link is on its way. It expires in an hour.
            </AlertDescription>
          </Alert>
        ) : (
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
              <form.AppField name="email">
                {(field) => <field.TextField label="Email" type="email" autoComplete="email" autoFocus />}
              </form.AppField>
              <form.AppForm>
                <form.SubmitButton className="w-full">Send reset link</form.SubmitButton>
              </form.AppForm>
            </FieldGroup>
          </form>
        )}
        <p className="mt-4 text-center text-sm">
          <Link to="/login" className="text-muted-foreground underline-offset-4 hover:underline">
            Back to sign in
          </Link>
        </p>
      </CardContent>
    </Card>
  );
}
