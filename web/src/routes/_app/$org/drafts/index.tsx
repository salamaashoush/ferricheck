import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import { useInfiniteQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Sparkles } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { draftsQuery, keys, locationsQuery, projectsQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormDialog } from "#/components/app/dialog";
import { useAppForm } from "#/components/app/form";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/drafts/")({
  validateSearch: z.object({ create: z.boolean().optional() }),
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
  // Only the projects the caller may make checks in.
  const projects = useSuspenseQuery(projectsQuery(org)).data.filter((p) => p.can.includes("checks.edit"));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const drafts = useInfiniteQuery(draftsQuery(org));
  const rows = drafts.data?.pages.flatMap((page) => page.items);
  const [creating, setCreating] = useCreateDialog();
  const online = locations.find((l) => l.status === "online") ?? locations[0];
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
      const draft = await unwrap(api.POST("/api/v1/orgs/{org}/drafts", { params: { path: { org } }, body: value }));
      await queryClient.invalidateQueries({ queryKey: keys.drafts(org) });
      await navigate({ to: "/$org/drafts/$draftId", params: { org, draftId: draft.id } });
    },
  });
  return (
    <Page>
      <PageHeader
        title="AI drafts"
        description="Describe what a user should be able to do. ferricheck opens the page, writes a browser check, and runs it until it passes."
        actions={
          <Button onClick={() => setCreating(true)}>
            <Sparkles /> New draft
          </Button>
        }
      />
      <FormDialog
        open={creating}
        onOpenChange={setCreating}
        title="New draft"
        description="The model writes the script once; scheduled runs never call it."
        submitLabel="Write the check"
        errorTitle="Draft not started"
        form={form}
      >
        <FieldGroup>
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
        </FieldGroup>
      </FormDialog>
      <DataTable
        label="Drafts"
        rows={rows}
        loading={drafts.isPending}
        error={drafts.error}
        onRetry={() => void drafts.refetch()}
        rowKey={(draft) => draft.id}
        columns={columns(org)}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!drafts.hasNextPage}
              loading={drafts.isFetchingNextPage}
              onLoad={() => void drafts.fetchNextPage()}
            />
          )
        }
        empty={
          <EmptyState
            icon={Sparkles}
            title="No drafts yet"
            description="Describe a journey and ferricheck writes a browser check for it."
            action={
              <Button size="sm" onClick={() => setCreating(true)}>
                New draft
              </Button>
            }
          />
        }
      />
    </Page>
  );
}

function columns(org: string): Column<Schemas["Draft"]>[] {
  return [
    { id: "status", header: "Status", width: "w-32", cell: (draft) => <StatusBadge status={draft.status} /> },
    {
      id: "goal",
      header: "Goal",
      grow: true,
      cell: (draft) => (
        <Link to="/$org/drafts/$draftId" params={{ org, draftId: draft.id }} className={`block truncate ${rowLink}`}>
          {draft.goal}
        </Link>
      ),
    },
    {
      id: "url",
      header: "Start URL",
      width: "w-72",
      hideBelow: "lg",
      cell: (draft) => <Truncate className="font-mono type-meta text-muted-foreground">{draft.url}</Truncate>,
    },
    {
      id: "started",
      header: "Started",
      align: "end",
      hideBelow: "sm",
      cell: (draft) => <Timestamp iso={draft.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
