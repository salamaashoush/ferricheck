import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery, visualSettingsQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { PageHeader } from "#/components/app/page";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { VisualSettingsSection } from "#/components/app/visual/settings";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { InputGroup, InputGroupAddon, InputGroupInput, InputGroupText } from "#/components/ui/input-group";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_app/$org/$project/settings/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(visualSettingsQuery(params.org, params.project)),
  staticData: { crumb: "General" },
  head: () => ({ meta: [{ title: "Project settings · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: General,
});

type Project = Schemas["Project"];

const READ_ONLY = "Only the project's admins can change this.";

/** Saves one field of the project from its own card. */
function useProjectSave(
  org: string,
  project: Project,
  body: Schemas["ProjectPatch"],
  success: string,
  onSaved: (updated: Project) => void,
) {
  return useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}", { params: { path: { org, project: project.id } }, body }),
      ),
    { success, invalidates: [[...keys.org(org), "projects"]], onSuccess: onSaved, inline: true },
  );
}

function NameCard({ org, project, admin }: { org: string; project: Project; admin: boolean }) {
  const { draft, setDraft, dirty, commit } = useDraft(project.name);
  const save = useProjectSave(org, project, { name: draft }, "Name saved", (updated) => commit(updated.name));
  return (
    <SettingsCard
      title="Name"
      description="How the project appears in the switcher, alerts and reports."
      hint={admin ? "Use 80 characters at most." : READ_ONLY}
      readOnly={!admin}
      save={{ dirty: dirty && draft.trim() !== "", pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Name not saved"
    >
      <Field>
        <FieldLabel htmlFor="project-name" className="sr-only">
          Name
        </FieldLabel>
        <Input
          id="project-name"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          maxLength={80}
          className="max-w-sm"
        />
      </Field>
    </SettingsCard>
  );
}

function SlugCard({ org, project, admin }: { org: string; project: Project; admin: boolean }) {
  const navigate = useNavigate();
  const { draft, setDraft, dirty, commit } = useDraft(project.slug);
  const [moved, setMoved] = useState<string>();
  // Navigates once the committed draft has rendered, so the page's leave
  // guard no longer counts this card as unsaved.
  useEffect(() => {
    if (moved && !dirty) void navigate({ to: "/$org/$project/settings", params: { org, project: moved } });
  }, [moved, dirty, navigate, org]);
  const save = useProjectSave(org, project, { slug: draft }, "Slug saved", (updated) => {
    commit(updated.slug);
    if (updated.slug !== project.slug) setMoved(updated.slug);
  });
  return (
    <SettingsCard
      title="Slug"
      description="In every URL of the project, its deploy file and its CI jobs. Links, deploy files and pipelines that name the old slug stop working when it changes."
      hint={admin ? "Lowercase letters, digits and dashes." : READ_ONLY}
      readOnly={!admin}
      save={{ dirty: dirty && draft.trim() !== "", pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Slug not saved"
    >
      <Field>
        <FieldLabel htmlFor="project-slug" className="sr-only">
          Slug
        </FieldLabel>
        <InputGroup className="max-w-sm">
          <InputGroupAddon>
            <InputGroupText className="font-mono">/{org}/</InputGroupText>
          </InputGroupAddon>
          <InputGroupInput
            id="project-slug"
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
            spellCheck={false}
            autoCapitalize="none"
            className="font-mono"
          />
        </InputGroup>
      </Field>
    </SettingsCard>
  );
}

function DescriptionCard({ org, project, admin }: { org: string; project: Project; admin: boolean }) {
  const { draft, setDraft, dirty, commit } = useDraft(project.description);
  const save = useProjectSave(org, project, { description: draft }, "Description saved", (updated) =>
    commit(updated.description),
  );
  return (
    <SettingsCard
      title="Description"
      description="What the project watches, for people choosing between projects."
      hint={admin ? "Use 500 characters at most." : READ_ONLY}
      readOnly={!admin}
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Description not saved"
    >
      <Field>
        <FieldLabel htmlFor="project-description" className="sr-only">
          Description
        </FieldLabel>
        <Textarea
          id="project-description"
          rows={3}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          maxLength={500}
          placeholder="The shop's checkout, search and accounts"
        />
      </Field>
    </SettingsCard>
  );
}

function DeleteProject({ org, project, last }: { org: string; project: Project; last: boolean }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const remove = useAction(
    () =>
      unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}", { params: { path: { org, project: project.id } } })),
    {
      success: `${project.name} deleted`,
      onSuccess: async () => {
        await navigate({ to: "/$org", params: { org } });
        await queryClient.invalidateQueries({ queryKey: keys.org(org) });
      },
      inline: true,
    },
  );
  return (
    <SettingsCard
      tone="danger"
      title="Delete project"
      description={`Its ${project.counts.checks} ${project.counts.checks === 1 ? "check" : "checks"}, their runs and incidents, its suites, sessions, values, tunnels and browser files go with it.`}
      hint={last ? "The organization's last project cannot be deleted." : "This cannot be undone."}
      error={remove.error}
      errorTitle="Not deleted"
      actions={
        !last && (
          <ConfirmDialog
            title={`Delete ${project.name}?`}
            description="This removes the project and everything in it for good. It cannot be undone."
            action="Delete project"
            confirmText={project.slug}
            onConfirm={() => remove.mutateAsync(undefined)}
          >
            <Button variant="destructive" size="sm">
              Delete project
            </Button>
          </ConfirmDialog>
        )
      }
    />
  );
}

function General() {
  const { org, project: slug } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const project = projects.find((p) => p.slug === slug);
  if (!project) return null;
  const admin = project.can.includes("project.edit");
  return (
    <>
      <PageHeader title="General" description={`${project.name}'s name, address and visual testing.`} />
      <NameCard org={org} project={project} admin={admin} />
      <SlugCard org={org} project={project} admin={admin} />
      <DescriptionCard org={org} project={project} admin={admin} />
      <VisualSettingsSection org={org} project={slug} admin={admin} />
      {project.can.includes("project.delete") && (
        <DeleteProject org={org} project={project} last={projects.length <= 1} />
      )}
    </>
  );
}
