import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, meQuery, orgQuery, projectsQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { ActionError } from "#/components/app/inline-alert";

export const Route = createFileRoute("/_app/$org/settings/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  staticData: { crumb: "General" },
  head: () => ({ meta: [{ title: "Settings · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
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
      inline: true,
    },
  );
  const requireMfa = useAction(
    (on: boolean) => unwrap(api.PATCH("/api/v1/orgs/{org}", { params: { path: { org } }, body: { requireMfa: on } })),
    {
      success: (updated) =>
        updated.requireMfa ? "Two-factor authentication is now required" : "Two-factor authentication is optional",
      invalidates: [[...keys.org(org), "detail"]],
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
      inline: true,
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
    <Narrow>
      <PageHeader title="General" description="Your organization and its projects." />
      <FormSection
        title="Organization"
        description={
          admin ? "Its name in alerts, and the address of every page." : "Only owners and admins can change these."
        }
        actions={
          admin && (
            <Button size="sm" onClick={() => save.mutate(undefined)} disabled={save.isPending}>
              Save
            </Button>
          )
        }
      >
        <ActionError action={save} title="Organization not saved" />
        <Field>
          <FieldLabel htmlFor="org-name">Name</FieldLabel>
          <Input id="org-name" value={name} onChange={(e) => setName(e.target.value)} disabled={!admin} />
        </Field>
        <Field>
          <FieldLabel htmlFor="org-slug">URL</FieldLabel>
          <Input id="org-slug" value={slug} onChange={(e) => setSlug(e.target.value)} disabled={!admin} />
          <FieldDescription>Links in alerts and bookmarks change with it.</FieldDescription>
        </Field>
      </FormSection>

      <FormSection
        title="Security"
        description={admin ? "Rules every member signs in under." : "Only owners and admins can change these."}
      >
        <Field orientation="horizontal" className="justify-between">
          <div className="flex flex-col gap-1">
            <FieldLabel htmlFor="require-mfa">Require two-factor authentication</FieldLabel>
            <FieldDescription>
              Members without an authenticator app are turned away until they set one up. Sessions from your single
              sign-on provider count, since it asks for its own factors.
            </FieldDescription>
          </div>
          <Switch
            id="require-mfa"
            checked={organization.requireMfa}
            disabled={!admin || requireMfa.isPending}
            onCheckedChange={(on) => requireMfa.mutate(on)}
          />
        </Field>
      </FormSection>

      <section className="mt-8">
        <h2 className="type-heading">Projects</h2>
        <p className="mt-0.5 mb-3 text-muted-foreground">
          Group checks by product or team; alerts, secrets and variables can be scoped to one. Open a project for its
          values and environments.
        </p>
        <DataTable
          label="Projects"
          rows={projects}
          rowKey={(p) => p.id}
          columns={[
            {
              id: "name",
              header: "Name",
              grow: true,
              cell: (p) => (
                <Link
                  to="/$org/settings/projects/$projectId"
                  params={{ org, projectId: p.id }}
                  className={`truncate ${rowLink}`}
                >
                  {p.name}
                </Link>
              ),
            },
            { id: "checks", header: "Checks", align: "end", cell: (p) => p.checks },
            {
              id: "failing",
              header: "Failing",
              align: "end",
              cell: (p) => <span className={p.failing > 0 ? "text-bad-foreground" : undefined}>{p.failing}</span>,
            },
            {
              id: "remove",
              header: <span className="sr-only">Delete</span>,
              width: "w-10",
              cell: (p) =>
                admin &&
                projects.length > 1 && (
                  <Confirm
                    title={`Delete ${p.name}?`}
                    description={`Its ${p.checks} checks and their history are deleted too.`}
                    action="Delete project"
                    onConfirm={() => removeProject.mutate(p.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Delete ${p.name}`} className={aboveRowLink}>
                      <Trash2 />
                    </Button>
                  </Confirm>
                ),
            },
          ]}
          footer={
            admin && (
              <form
                method="post"
                className="flex flex-wrap gap-2 border-t bg-sunken px-4 py-2.5"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (project.trim()) addProject.mutate(undefined);
                }}
              >
                <ActionError action={addProject} title="Project not added" className="w-full" />
                <Input
                  aria-label="New project name"
                  placeholder="New project name"
                  value={project}
                  onChange={(e) => setProject(e.target.value)}
                  className="h-8 flex-1 bg-card"
                />
                <Button type="submit" variant="outline" size="sm" disabled={!project.trim() || addProject.isPending}>
                  <Plus /> Add project
                </Button>
              </form>
            )
          }
        />
      </section>

      {organization.role === "owner" && (
        <FormSection
          tone="bad"
          title="Delete organization"
          description="Every check, run, artifact and incident goes with it."
          actions={
            <Confirm
              title={`Delete ${organization.name}?`}
              description="This removes everything in the organization for good. It cannot be undone."
              action="Delete organization"
              confirmText={organization.slug}
              onConfirm={() => deleteOrg.mutate(undefined)}
            >
              <Button variant="destructive" size="sm">
                Delete organization
              </Button>
            </Confirm>
          }
        >
          <p className="text-muted-foreground">
            Export what you need first, from the Data page. Members, API keys and runners lose access at once, public
            status pages go dark and the address becomes free for anyone; artifacts and records are then removed in the
            background.
          </p>
        </FormSection>
      )}
    </Narrow>
  );
}
