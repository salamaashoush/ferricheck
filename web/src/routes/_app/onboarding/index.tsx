import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { meQuery } from "#/api/queries";
import { AuthHeader } from "#/components/app/auth-header";
import { Brand } from "#/components/app/brand";
import { useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { FieldGroup } from "#/components/ui/field";

export const Route = createFileRoute("/_app/onboarding/")({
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
        await navigate({ to: "/onboarding/$org", params: { org: org.slug } });
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });
  return (
    <div className="flex min-h-svh flex-col gap-4 p-6 md:p-10">
      <Brand className="text-lg" />
      <main className="flex flex-1 justify-center py-8 md:pt-[14vh]">
        <div className="flex w-full max-w-sm flex-col gap-6">
          <AuthHeader
            title="Create an organization"
            description="Teammates, billing and shared settings live in an organization; its projects hold the checks. You can rename it later."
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
                <InlineAlert tone="bad" title="Not created">
                  {error}
                </InlineAlert>
              )}
              <form.AppField name="name">
                {(field) => <field.TextField label="Name" placeholder="Acme Inc." autoFocus />}
              </form.AppField>
              <form.AppForm>
                <form.SubmitButton className="w-full">Create organization</form.SubmitButton>
              </form.AppForm>
            </FieldGroup>
          </form>
        </div>
      </main>
    </div>
  );
}
