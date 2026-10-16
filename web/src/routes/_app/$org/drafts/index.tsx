import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Sparkles } from "lucide-react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { draftsQuery, keys, locationsQuery, projectsQuery } from "#/api/queries";
import { useAppForm } from "#/components/app/form";
import { Page, PageHeader } from "#/components/app/page";
import { StatusBadge } from "#/components/app/status";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/drafts/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "AI drafts · ferricheck" }] }),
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
      <div className="grid gap-6 lg:grid-cols-[420px_1fr]">
        <Card>
          <CardHeader>
            <CardTitle className="flex items-center gap-2 text-base">
              <Sparkles className="size-4" /> New draft
            </CardTitle>
            <CardDescription>The model writes the script once; scheduled runs never call it.</CardDescription>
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
                <form.AppField name="goal">
                  {(field) => (
                    <field.TextareaField
                      label="Goal"
                      rows={4}
                      placeholder="A visitor can search for 'running shoes', open the first result and add it to the cart."
                    />
                  )}
                </form.AppField>
                <form.AppField name="url">{(field) => <field.TextField label="Start URL" />}</form.AppField>
                <div className="grid grid-cols-2 gap-3">
                  <form.Field name="locationId">
                    {(field) => (
                      <Field>
                        <FieldLabel>Location</FieldLabel>
                        <Select value={field.state.value} onValueChange={field.handleChange}>
                          <SelectTrigger>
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
                          <SelectTrigger>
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
                          <SelectTrigger>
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
                <form.AppForm>
                  <form.SubmitButton>
                    <Sparkles /> Write the check
                  </form.SubmitButton>
                </form.AppForm>
              </FieldGroup>
            </form>
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Recent drafts</CardTitle>
          </CardHeader>
          <CardContent>
            {drafts.data?.items.length ? (
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Goal</TableHead>
                    <TableHead>Status</TableHead>
                    <TableHead className="text-right">Started</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {drafts.data.items.map((draft) => (
                    <TableRow
                      key={draft.id}
                      className="cursor-pointer"
                      onClick={() =>
                        navigate({
                          to: "/$org/drafts/$draftId",
                          params: { org, draftId: draft.id },
                        })
                      }
                    >
                      <TableCell className="max-w-md truncate">
                        <Link
                          to="/$org/drafts/$draftId"
                          params={{ org, draftId: draft.id }}
                          className="hover:underline"
                          onClick={(event) => event.stopPropagation()}
                        >
                          {draft.goal}
                        </Link>
                      </TableCell>
                      <TableCell>
                        <StatusBadge status={draft.status} />
                      </TableCell>
                      <TableCell className="text-right text-muted-foreground">{ago(draft.createdAt)}</TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            ) : (
              <p className="py-8 text-center text-sm text-muted-foreground">No drafts yet.</p>
            )}
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
