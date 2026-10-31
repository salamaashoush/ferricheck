import { useNavigate } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery } from "#/api/queries";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { RadioCards } from "#/components/app/radio-cards";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Spinner } from "#/components/ui/spinner";
import { Input } from "#/components/ui/input";
import { Textarea } from "#/components/ui/textarea";

/** The slug the server derives from a name: lowercase letters and digits, dashes between words. */
export function slugOf(name: string) {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+/, "")
    .slice(0, 40)
    .replace(/-+$/, "");
}

/** `slug`, or the first of `slug-2`, `slug-3` and so on that is not `taken`. */
export function freeSlug(slug: string, taken: Set<string>) {
  if (!slug || !taken.has(slug)) return slug;
  let n = 2;
  while (taken.has(`${slug}-${n}`)) n += 1;
  return `${slug}-${n}`;
}

export type ProjectDraft = {
  name: string;
  /** What the person typed into Slug, or undefined while it follows the name. */
  slug?: string;
  description: string;
  defaultAccess: Schemas["DefaultAccess"];
};

export const EMPTY_PROJECT: ProjectDraft = { name: "", description: "", defaultAccess: "member" };

/**
 * A new project's fields and how to create it. The slug follows the name
 * until edited, stepping past the slugs projects the caller can see hold,
 * old ones included; the server names the next free one for a slug a
 * private project holds.
 */
export function useNewProject(org: string, onCreated: (project: Schemas["Project"]) => unknown) {
  const [draft, setDraft] = useState<ProjectDraft>(EMPTY_PROJECT);
  const projects = useQuery(projectsQuery(org));
  const taken = new Set((projects.data ?? []).flatMap((p) => [p.slug, ...p.aliases.map((a) => a.slug)]));
  const derived = freeSlug(slugOf(draft.name), taken);
  const slug = draft.slug ?? derived;
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects", {
          params: { path: { org } },
          body: {
            name: draft.name,
            slug: slug || null,
            description: draft.description,
            defaultAccess: draft.defaultAccess,
          },
        }),
      ),
    {
      success: (project) => `Created ${project.name}`,
      invalidates: [[...keys.org(org), "projects"]],
      onSuccess: (project) => void onCreated(project),
      inline: true,
    },
  );
  return {
    draft,
    slug,
    derivedFrom: draft.slug === undefined && derived !== slugOf(draft.name) ? slugOf(draft.name) : undefined,
    update: (patch: Partial<ProjectDraft>) => setDraft((current) => ({ ...current, ...patch })),
    reset: () => setDraft(EMPTY_PROJECT),
    create,
  };
}

type NewProject = ReturnType<typeof useNewProject>;

export function ProjectNameField({ project, autoFocus }: { project: NewProject; autoFocus?: boolean }) {
  return (
    <Field>
      <FieldLabel htmlFor="project-name">Name</FieldLabel>
      <DialogField name="name">
        {(error) => (
          <Input
            id="project-name"
            value={project.draft.name}
            onChange={(e) => project.update({ name: e.target.value })}
            placeholder="Storefront"
            autoComplete="off"
            autoFocus={autoFocus}
            maxLength={80}
            aria-invalid={Boolean(error) || undefined}
          />
        )}
      </DialogField>
    </Field>
  );
}

export function ProjectSlugField({ project }: { project: NewProject }) {
  return (
    <Field>
      <FieldLabel htmlFor="project-slug">Slug</FieldLabel>
      <DialogField
        name="slug"
        description={
          project.derivedFrom
            ? `In URLs, deploy files and CI. ${project.derivedFrom} is taken, so this is the next free one.`
            : "In URLs, deploy files and CI."
        }
      >
        {(error) => (
          <Input
            id="project-slug"
            value={project.slug}
            onChange={(e) => project.update({ slug: e.target.value.toLowerCase().replace(/[^a-z0-9-]/g, "-") })}
            placeholder="storefront"
            autoComplete="off"
            spellCheck={false}
            autoCapitalize="none"
            maxLength={63}
            className="font-mono"
            aria-invalid={Boolean(error) || undefined}
          />
        )}
      </DialogField>
    </Field>
  );
}

function DescriptionField({ project }: { project: NewProject }) {
  return (
    <Field>
      <FieldLabel htmlFor="project-description">
        Description <span className="font-normal text-faint">(optional)</span>
      </FieldLabel>
      <DialogField name="description">
        {(error) => (
          <Textarea
            id="project-description"
            rows={2}
            value={project.draft.description}
            onChange={(e) => project.update({ description: e.target.value })}
            placeholder="The shop's checkout, search and accounts"
            maxLength={500}
            aria-invalid={Boolean(error) || undefined}
          />
        )}
      </DialogField>
    </Field>
  );
}

function DefaultAccessField({ project, orgName, columns }: { project: NewProject; orgName: string; columns?: 1 | 3 }) {
  return (
    <RadioCards<Schemas["DefaultAccess"]>
      legend="Default access"
      columns={columns}
      name="new-project-access"
      value={project.draft.defaultAccess}
      onValueChange={(defaultAccess) => project.update({ defaultAccess })}
      options={[
        {
          value: "member",
          title: `Everyone in ${orgName} as members`,
          description: "Everyone in the organization works here.",
        },
        { value: "viewer", title: "Everyone as viewers", description: "Everyone reads; people you add change it." },
        { value: "none", title: "Only people added", description: "Nobody else sees it at all." },
      ]}
    />
  );
}

/** Name, slug, description and default access, for the dialog and the first-project page alike. */
export function NewProjectFields({ project, orgName }: { project: NewProject; orgName: string }) {
  return (
    <>
      <ProjectNameField project={project} autoFocus />
      <ProjectSlugField project={project} />
      <DescriptionField project={project} />
      <DefaultAccessField project={project} orgName={orgName} columns={3} />
    </>
  );
}

/** Creates a project and opens its overview, from the switcher, the Projects page, Create and Find. */
export function NewProjectDialog({
  org,
  orgName,
  open,
  onOpenChange,
}: {
  org: string;
  orgName: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const project = useNewProject(org, (created) =>
    navigate({ to: "/$org/$project", params: { org, project: created.slug } }),
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) project.reset();
      }}
      title="New project"
      size="lg"
      description="One team's or product's checks, configuration and access. You become its admin."
      submitLabel="Create project"
      errorTitle="Project not created"
      submitDisabled={!project.draft.name.trim() || !project.slug}
      onSubmit={() => project.create.mutateAsync(undefined)}
    >
      <NewProjectFields project={project} orgName={orgName} />
    </FormDialog>
  );
}

/**
 * The create fields on a page of their own, for an organization with no
 * project yet: every field, or for onboarding only the name and slug.
 */
export function NewProjectForm({
  org,
  orgName,
  fields = "all",
  submitLabel = "Create project",
  footer,
}: {
  org: string;
  orgName: string;
  fields?: "all" | "name";
  submitLabel?: string;
  footer?: ReactNode;
}) {
  const navigate = useNavigate();
  const project = useNewProject(org, (created) =>
    navigate({ to: "/$org/$project", params: { org, project: created.slug } }),
  );
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (project.draft.name.trim() && project.slug) project.create.mutate(undefined);
  };
  return (
    <form method="post" noValidate onSubmit={submit} aria-label="New project">
      <FieldGroup className="gap-5">
        {project.create.error ? (
          <InlineAlert tone="bad" title="Project not created">
            {errorMessage(project.create.error)}
          </InlineAlert>
        ) : null}
        <ProjectNameField project={project} autoFocus />
        <ProjectSlugField project={project} />
        {fields === "all" && (
          <>
            <DescriptionField project={project} />
            <DefaultAccessField project={project} orgName={orgName} />
          </>
        )}
        <div className="flex flex-wrap items-center justify-between gap-3">
          {footer}
          <Button
            type="submit"
            className="ml-auto"
            disabled={!project.draft.name.trim() || !project.slug || project.create.isPending}
            aria-busy={project.create.isPending || undefined}
          >
            {project.create.isPending && <Spinner />}
            {submitLabel}
          </Button>
        </div>
      </FieldGroup>
    </form>
  );
}
