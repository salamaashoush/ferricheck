import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { meQuery } from "#/api/queries";
import { Brand } from "#/components/app/brand";
import { useAppForm } from "#/components/app/form";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { FieldGroup } from "#/components/ui/field";

export const Route = createFileRoute("/_app/onboarding")({
  head: () => ({ meta: [{ title: "Create an organization · ferricheck" }] }),
  component: Onboarding,
});

function Onboarding() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: { name: "" },
    validators: {
      onSubmit: z.object({ name: z.string().trim().min(2, "Name your organization") }),
    },
    onSubmit: async ({ value }) => {
      try {
        const org = await unwrap(api.POST("/api/v1/orgs", { body: { name: value.name } }));
        await queryClient.invalidateQueries({ queryKey: meQuery.queryKey });
        await navigate({ to: "/$org", params: { org: org.slug } });
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });
  return (
    <div className="flex min-h-svh flex-col items-center justify-center gap-6 bg-muted/40 p-6">
      <Brand className="text-lg" />
      <Card className="w-full max-w-sm">
        <CardHeader>
          <CardTitle className="text-xl">Create an organization</CardTitle>
          <CardDescription>Checks, alerts and teammates live in an organization.</CardDescription>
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
              <form.AppField name="name">
                {(field) => <field.TextField label="Name" placeholder="Acme Inc." autoFocus />}
              </form.AppField>
              <form.AppForm>
                <form.SubmitButton className="w-full">Create</form.SubmitButton>
              </form.AppForm>
            </FieldGroup>
          </form>
        </CardContent>
      </Card>
    </div>
  );
}
