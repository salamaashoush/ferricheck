import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery, visualSettingsQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { PreviousSlugs, ProjectLifecycleCard } from "#/components/app/project-lifecycle";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { VisualSettingsSection } from "#/components/app/visual/settings";
import { useAction } from "#/hooks/use-action";
import { findProject } from "#/lib/projects";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { InputGroup, InputGroupAddon, InputGroupInput, InputGroupText } from "#/components/ui/input-group";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_app/$org/$project/settings/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(visualSettingsQuery(params.org, params.project)),
  staticData: { crumb: "General" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: General,
});

type Project = Schemas["Project"];

const READ_ONLY = "Only the project's admins can change this.";
const ARCHIVED = "Restore the project to change this.";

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
      collapsible
      summary={[draft.trim() || project.name]}
      hint={admin ? "Use 80 characters at most." : project.archivedAt ? ARCHIVED : READ_ONLY}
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
      description="In every URL of the project, its deploy file and its CI jobs. A slug it had before keeps working, with a warning to update, until you release it below."
      collapsible
      summary={[
        `/${org}/${draft.trim() || project.slug}`,
        project.aliases.length > 0 && `${project.aliases.length} previous`,
      ]}
      hint={admin ? "Lowercase letters, digits and dashes." : project.archivedAt ? ARCHIVED : READ_ONLY}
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
      <PreviousSlugs org={org} project={project} admin={admin} />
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
      collapsible
      summary={[draft.trim() ? "Set" : "None"]}
      hint={admin ? "Use 500 characters at most." : project.archivedAt ? ARCHIVED : READ_ONLY}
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

function General() {
  const { org, project: slug } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const project = findProject(projects, slug);
  if (!project) return null;
  const admin = project.can.includes("project.edit");
  const description = project.archivedAt
    ? `${project.name}'s name, address and visual testing, read only while it is archived.`
    : `${project.name}'s name, address and visual testing.`;
  return (
    <>
      <PageHeader title="General" description={description} />
      <NameCard org={org} project={project} admin={admin} />
      <SlugCard org={org} project={project} admin={admin} />
      <DescriptionCard org={org} project={project} admin={admin} />
      <VisualSettingsSection
        org={org}
        project={slug}
        admin={admin}
        readOnlyHint={project.archivedAt ? ARCHIVED : undefined}
      />
      <ProjectLifecycleCard org={org} project={project} />
    </>
  );
}
