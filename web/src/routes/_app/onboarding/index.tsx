import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { meQuery } from "#/api/queries";
import { AuthHeader } from "#/components/app/auth-header";
import { AuthFrame } from "#/components/app/auth-frame";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { slugOf } from "#/components/app/new-project";
import { FieldGroup } from "#/components/ui/field";
import { useServerMeta } from "#/lib/meta";

export const Route = createFileRoute("/_app/onboarding/")({
  head: () => ({ meta: [{ title: "Set up your organization · ferricheck" }] }),
  component: Onboarding,
});

const schema = z.object({
  name: z.string().trim().min(2, "Name your organization"),
  slug: z.string(),
  project: z.object({ name: z.string().trim().min(1, "Name the first project"), slug: z.string() }),
});

/** Where a slug shows, and Change to type one instead of the one the name makes. */
function SlugHint({ path, onChange }: { path: string; onChange: () => void }) {
  return (
    <>
      Its pages are at <span className="font-mono">{path}</span>.{" "}
      <button type="button" className="text-link hover:underline" onClick={onChange}>
        Change
      </button>
    </>
  );
}

/**
 * The organization and its first project, named on one screen and made in
 * one request, so a refused project leaves no organization behind.
 */
function Onboarding() {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const meta = useServerMeta();
  const [error, setError] = useState<string>();
  const [editing, setEditing] = useState({ org: false, project: false });
  const form = useAppForm({
    defaultValues: { name: "", slug: "", project: { name: "", slug: "" } },
    listeners: { onChange: retireServerError },
    validators: { onSubmit: schema },
    onSubmit: async ({ value }) => {
      setError(undefined);
      clearServerErrors(form);
      try {
        const created = await unwrap(
          api.POST("/api/v1/orgs", {
            body: {
              name: value.name,
              slug: editing.org && value.slug ? value.slug : null,
              project: {
                name: value.project.name,
                slug: editing.project && value.project.slug ? value.project.slug : null,
              },
            },
          }),
        );
        // Fetched, not just marked stale: the next route checks the person's
        // organizations from the cache, which must hold the new one.
        await queryClient.fetchQuery({ ...meQuery, staleTime: 0 });
        await navigate({ to: "/$org/$project", params: { org: created.slug, project: created.project! } });
      } catch (cause) {
        // A slug the name made is refused on the name, which the person typed.
        setError(
          placeError(form, cause, (field) =>
            field === "slug" && !editing.org
              ? "name"
              : field === "project.slug" && !editing.project
                ? "project.name"
                : field,
          ),
        );
      }
    },
  });
  return (
    <AuthFrame>
      <AuthHeader
        title="Set up your organization"
        description={
          meta.billing
            ? "Teammates, billing and shared settings live in an organization; its projects hold the checks."
            : "Teammates and shared settings live in an organization; its projects hold the checks."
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
            <InlineAlert tone="bad" title="Not created">
              {error}
            </InlineAlert>
          )}
          <form.Subscribe selector={(state) => state.values}>
            {(values) => (
              <>
                <form.AppField name="name">
                  {(field) => (
                    <field.TextField
                      label="Organization name"
                      placeholder="Acme"
                      autoComplete="organization"
                      autoFocus
                      description={
                        editing.org ? undefined : (
                          <SlugHint
                            path={`/${slugOf(values.name) || "acme"}`}
                            onChange={() => {
                              form.setFieldValue("slug", slugOf(values.name));
                              setEditing((current) => ({ ...current, org: true }));
                            }}
                          />
                        )
                      }
                    />
                  )}
                </form.AppField>
                {editing.org && (
                  <form.AppField name="slug">
                    {(field) => (
                      <field.TextField
                        label="Organization slug"
                        className="font-mono"
                        autoComplete="off"
                        spellCheck={false}
                        description="In every address of the organization."
                      />
                    )}
                  </form.AppField>
                )}
                <form.AppField name="project.name">
                  {(field) => (
                    <field.TextField
                      label="First project"
                      placeholder="Storefront"
                      autoComplete="off"
                      description={
                        editing.project ? undefined : (
                          <SlugHint
                            path={`/${(editing.org && values.slug) || slugOf(values.name) || "acme"}/${slugOf(values.project.name) || "storefront"}`}
                            onChange={() => {
                              form.setFieldValue("project.slug", slugOf(values.project.name));
                              setEditing((current) => ({ ...current, project: true }));
                            }}
                          />
                        )
                      }
                    />
                  )}
                </form.AppField>
                {editing.project && (
                  <form.AppField name="project.slug">
                    {(field) => (
                      <field.TextField
                        label="Project slug"
                        className="font-mono"
                        autoComplete="off"
                        spellCheck={false}
                        description="In every address of the project, its deploy files and CI."
                      />
                    )}
                  </form.AppField>
                )}
              </>
            )}
          </form.Subscribe>
          <form.AppForm>
            <form.SubmitButton className="w-full">Create organization</form.SubmitButton>
          </form.AppForm>
        </FieldGroup>
      </form>
    </AuthFrame>
  );
}
