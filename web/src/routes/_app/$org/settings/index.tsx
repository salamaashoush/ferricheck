import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, meQuery, orgQuery, projectsQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { Page, PageHeader } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";

export const Route = createFileRoute("/_app/$org/settings/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Settings · ferricheck" }] }),
  component: General,
});

function General() {
  const { org } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [name, setName] = useState(organization.name);
  const [slug, setSlug] = useState(organization.slug);
  const [project, setProject] = useState("");
  const admin = organization.role === "owner" || organization.role === "admin";

  const save = useAction(
    () => unwrap(api.PATCH("/api/v1/orgs/{org}", { params: { path: { org } }, body: { name, slug } })),
    {
      success: "Saved",
      invalidates: [meQuery.queryKey],
      onSuccess: (updated) => {
        if (updated.slug !== org) void navigate({ to: "/$org/settings", params: { org: updated.slug } });
      },
    },
  );
  const addProject = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects", {
          params: { path: { org } },
          body: { name: project },
        }),
      ),
    {
      success: "Project created",
      invalidates: [[...keys.org(org), "projects"]],
      onSuccess: () => setProject(""),
    },
  );
  const removeProject = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{id}", { params: { path: { org, id } } })),
    { success: "Project deleted", invalidates: [[...keys.org(org), "projects"], keys.checks(org)] },
  );
  const deleteOrg = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}", { params: { path: { org } } })), {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: meQuery.queryKey });
      await navigate({ to: "/" });
    },
  });

  return (
    <Page className="max-w-4xl">
      <PageHeader title="Settings" description="Your organization and its projects." />
      <div className="flex flex-col gap-6">
        <Card>
          <CardHeader>
            <CardTitle>Organization</CardTitle>
          </CardHeader>
          <CardContent>
            <FieldGroup>
              <Field>
                <FieldLabel htmlFor="org-name">Name</FieldLabel>
                <Input id="org-name" value={name} onChange={(e) => setName(e.target.value)} disabled={!admin} />
              </Field>
              <Field>
                <FieldLabel htmlFor="org-slug">URL</FieldLabel>
                <Input id="org-slug" value={slug} onChange={(e) => setSlug(e.target.value)} disabled={!admin} />
                <FieldDescription>Links in alerts and bookmarks change with it.</FieldDescription>
              </Field>
            </FieldGroup>
          </CardContent>
          {admin && (
            <CardFooter className="justify-end">
              <Button onClick={() => save.mutate(undefined)} disabled={save.isPending}>
                Save
              </Button>
            </CardFooter>
          )}
        </Card>

        <Card>
          <CardHeader>
            <CardTitle>Projects</CardTitle>
            <CardDescription>Group checks by product or team; alerts and secrets can be scoped to one.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-4">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead className="text-right">Checks</TableHead>
                  <TableHead className="text-right">Failing</TableHead>
                  <TableHead className="w-10" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {projects.map((p) => (
                  <TableRow key={p.id}>
                    <TableCell className="font-medium">{p.name}</TableCell>
                    <TableCell className="text-right tabular-nums">{p.checks}</TableCell>
                    <TableCell className="text-right tabular-nums">{p.failing}</TableCell>
                    <TableCell>
                      {admin && projects.length > 1 && (
                        <Confirm
                          title={`Delete ${p.name}?`}
                          description={`Its ${p.checks} checks and their history are deleted too.`}
                          onConfirm={() => removeProject.mutate(p.id)}
                        >
                          <Button variant="ghost" size="icon-sm" aria-label="Delete project">
                            <Trash2 />
                          </Button>
                        </Confirm>
                      )}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
            {admin && (
              <form
                method="post"
                className="flex gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (project.trim()) addProject.mutate(undefined);
                }}
              >
                <Input placeholder="New project name" value={project} onChange={(e) => setProject(e.target.value)} />
                <Button type="submit" variant="secondary" disabled={!project.trim() || addProject.isPending}>
                  <Plus /> Add
                </Button>
              </form>
            )}
          </CardContent>
        </Card>

        {organization.role === "owner" && (
          <Card className="border-destructive/40">
            <CardHeader>
              <CardTitle>Delete organization</CardTitle>
              <CardDescription>Every check, run, artifact and incident goes with it.</CardDescription>
            </CardHeader>
            <CardFooter>
              <Confirm
                title={`Delete ${organization.name}?`}
                description="This removes everything in the organization for good."
                onConfirm={() => deleteOrg.mutate(undefined)}
              >
                <Button variant="destructive">Delete organization</Button>
              </Confirm>
            </CardFooter>
          </Card>
        )}
      </div>
    </Page>
  );
}
