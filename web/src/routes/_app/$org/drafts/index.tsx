import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Sparkles } from "lucide-react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { draftsQuery, keys, locationsQuery, projectsQuery } from "#/api/queries";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Narrow, Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Field, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/drafts/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "AI drafts · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Drafts,
});

function Drafts() {
  const { org } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const drafts = useQuery(draftsQuery(org));
  const [error, setError] = useState<string>();
  const online = locations.find((l) => l.runnersOnline > 0) ?? locations[0];
  const form = useAppForm({
    defaultValues: {
      goal: "",
      url: "https://",
      projectId: projects[0]?.id ?? "",
      locationId: online?.id ?? "",
      browser: "chromium" as "chromium" | "firefox" | "webkit",
    },
    validators: {
      onSubmit: z.object({
        goal: z.string().trim().min(10, "Describe the journey in a sentence or two"),
        url: z.url("Enter the page to start from"),
        projectId: z.string().min(1),
        locationId: z.string().min(1, "Pick a location"),
        browser: z.enum(["chromium", "firefox", "webkit"]),
      }),
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const draft = await unwrap(api.POST("/api/v1/orgs/{org}/drafts", { params: { path: { org } }, body: value }));
        await queryClient.invalidateQueries({ queryKey: keys.drafts(org) });
        await navigate({ to: "/$org/drafts/$draftId", params: { org, draftId: draft.id } });
      } catch (cause) {
        setError(errorMessage(cause));
      }
    },
  });
  return (
    <Page>
      <PageHeader
        title="AI drafts"
        description="Describe what a user should be able to do. ferricheck opens the page, writes a browser check, and runs it until it passes."
      />
      <Narrow>
        <form
          method="post"
          onSubmit={(event) => {
            event.preventDefault();
            void form.handleSubmit();
          }}
        >
          <FormSection
            title="New draft"
            description="The model writes the script once; scheduled runs never call it."
            actions={
              <form.AppForm>
                <form.SubmitButton size="sm">
                  <Sparkles /> Write the check
                </form.SubmitButton>
              </form.AppForm>
            }
          >
            {error && (
              <InlineAlert tone="bad" title="Could not start the draft">
                {error}
              </InlineAlert>
            )}
            <form.AppField name="goal">
              {(field) => (
                <field.TextareaField
                  label="Goal"
                  rows={3}
                  placeholder="A visitor can search for 'running shoes', open the first result and add it to the cart."
                />
              )}
            </form.AppField>
            <form.AppField name="url">{(field) => <field.TextField label="Start URL" />}</form.AppField>
            <div className="grid gap-4 sm:grid-cols-2">
              <form.Field name="locationId">
                {(field) => (
                  <Field>
                    <FieldLabel>Location</FieldLabel>
                    <Select value={field.state.value} onValueChange={field.handleChange}>
                      <SelectTrigger aria-label="Location">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {locations.map((l) => (
                          <SelectItem key={l.id} value={l.id}>
                            {l.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </Field>
                )}
              </form.Field>
              <form.Field name="browser">
                {(field) => (
                  <Field>
                    <FieldLabel>Browser</FieldLabel>
                    <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as "chromium")}>
                      <SelectTrigger aria-label="Browser">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="chromium">Chromium</SelectItem>
                        <SelectItem value="firefox">Firefox</SelectItem>
                        <SelectItem value="webkit">WebKit</SelectItem>
                      </SelectContent>
                    </Select>
                  </Field>
                )}
              </form.Field>
            </div>
            {projects.length > 1 && (
              <form.Field name="projectId">
                {(field) => (
                  <Field>
                    <FieldLabel>Project</FieldLabel>
                    <Select value={field.state.value} onValueChange={field.handleChange}>
                      <SelectTrigger aria-label="Project">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {projects.map((p) => (
                          <SelectItem key={p.id} value={p.id}>
                            {p.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </Field>
                )}
              </form.Field>
            )}
          </FormSection>
        </form>
      </Narrow>

      <Section id="drafts" title="Recent drafts">
        <DataTable
          label="Drafts"
          rows={drafts.data?.items}
          loading={drafts.isPending}
          error={drafts.error}
          onRetry={() => void drafts.refetch()}
          rowKey={(draft) => draft.id}
          columns={columns(org)}
          empty={
            <EmptyState
              icon={Sparkles}
              title="No drafts yet"
              description="Describe a journey above and ferricheck writes a browser check for it."
            />
          }
        />
      </Section>
    </Page>
  );
}

function columns(org: string): Column<Schemas["Draft"]>[] {
  return [
    {
      id: "goal",
      header: "Goal",
      grow: true,
      cell: (draft) => (
        <div className="flex min-w-0 items-baseline gap-3">
          <Link to="/$org/drafts/$draftId" params={{ org, draftId: draft.id }} className={`truncate ${rowLink}`}>
            {draft.goal}
          </Link>
          <span className="hidden truncate font-mono type-meta text-faint lg:inline">{draft.url}</span>
        </div>
      ),
    },
    { id: "status", header: "Status", width: "w-32", cell: (draft) => <StatusBadge status={draft.status} /> },
    {
      id: "started",
      header: "Started",
      align: "end",
      hideBelow: "sm",
      cell: (draft) => <Timestamp iso={draft.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
