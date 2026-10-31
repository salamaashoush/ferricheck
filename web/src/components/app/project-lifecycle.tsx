import { useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Archive, ArchiveRestore } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, meQuery, projectImpactQuery } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { SettingsCard } from "#/components/app/settings";
import { Skeleton } from "#/components/ui/skeleton";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { InputGroup, InputGroupAddon, InputGroupInput, InputGroupText } from "#/components/ui/input-group";
import { Field, FieldLabel } from "#/components/ui/field";
import { count, day } from "#/lib/format";

type Project = Schemas["Project"];

function plural(n: number, word: string, many = `${word}s`) {
  return `${count(n)} ${n === 1 ? word : many}`;
}

/** Brings an archived project back, refreshing every list that shows it. */
function useUnarchive(org: string, project: Project) {
  return useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/unarchive", {
          params: { path: { org, project: project.id } },
        }),
      ),
    { success: `${project.name} restored`, invalidates: [keys.org(org)] },
  );
}

/**
 * The strip under the top bar on every page of an archived project: who
 * archived it and when, and Restore for those who may.
 */
export function ArchivedBanner({ org, project }: { org: string; project: Project }) {
  const restore = useUnarchive(org, project);
  if (!project.archivedAt) return null;
  return (
    <div role="status" className="border-b bg-sunken">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2 px-4 py-2.5 md:px-8">
        <Archive aria-hidden className="size-4 shrink-0 text-muted-foreground" />
        <span className="font-medium">
          Archived{project.archivedBy ? ` by ${project.archivedBy}` : ""} on{" "}
          <time dateTime={project.archivedAt} suppressHydrationWarning>
            {day(project.archivedAt)}
          </time>
          .
        </span>
        <span className="min-w-0 text-muted-foreground">Its history stays; nothing in it runs or changes.</span>
        {project.can.includes("project.archive") && (
          <Button
            size="sm"
            variant="outline"
            className="ml-auto"
            disabled={restore.isPending}
            onClick={() => restore.mutate(undefined)}
          >
            <ArchiveRestore /> Restore
          </Button>
        )}
      </div>
    </div>
  );
}

/** What deleting the project takes with it, as the API counts it. */
function Impact({ org, project }: { org: string; project: Project }) {
  const impact = useQuery(projectImpactQuery(org, project.id));
  if (impact.isPending) {
    return (
      <div className="flex flex-col gap-2" aria-busy>
        <Skeleton className="h-4 w-3/4" />
        <Skeleton className="h-4 w-1/2" />
      </div>
    );
  }
  if (!impact.data) return null;
  const i = impact.data;
  const goes = [
    i.checks > 0 && `${plural(i.checks, "check")} with ${plural(i.runs, "run")} and ${plural(i.incidents, "incident")}`,
    i.suites > 0 && `${plural(i.suites, "suite")} (${plural(i.suiteRuns, "run")})`,
    i.sessions > 0 && plural(i.sessions, "browser session"),
    i.drafts > 0 && plural(i.drafts, "AI draft"),
    i.environments > 0 && plural(i.environments, "environment"),
    i.values > 0 && plural(i.values, "variable or secret", "variables and secrets"),
    i.tunnels > 0 && plural(i.tunnels, "tunnel"),
    i.browserFiles > 0 && plural(i.browserFiles, "browser file"),
    i.baselines > 0 && plural(i.baselines, "screenshot baseline"),
  ].filter((line): line is string => Boolean(line));
  const people = [...i.people.map((p) => p.name || p.email), ...i.keys.map((k) => `the key ${k.name}`)];
  return (
    <div className="flex flex-col gap-3 type-prose">
      {goes.length > 0 ? (
        <ul className="flex list-disc flex-col gap-1 pl-5 marker:text-faint">
          {goes.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </ul>
      ) : (
        <p className="text-muted-foreground">The project holds nothing yet.</p>
      )}
      {i.statusPageComponents.length > 0 && (
        <p>
          <span className="font-medium">Leaves status pages:</span>{" "}
          {i.statusPageComponents.map((c) => `${c.name} on ${c.statusPage}`).join(", ")}.
        </p>
      )}
      {people.length > 0 && (
        <p>
          <span className="font-medium">Left with no project:</span> {people.join(", ")}.
        </p>
      )}
    </div>
  );
}

/** Archive and delete, at the foot of a project's General settings. */
export function ProjectLifecycleCard({ org, project }: { org: string; project: Project }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const archive = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/archive", {
          params: { path: { org, project: project.id } },
        }),
      ),
    {
      success: `${project.name} archived`,
      invalidates: [keys.org(org)],
      inline: true,
    },
  );
  const unarchive = useUnarchive(org, project);
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}", {
          params: { path: { org, project: project.id } },
        }),
      ),
    {
      success: `${project.name} deleted; restore it from All projects for 30 days`,
      onSuccess: async () => {
        await navigate({
          to: "/$org/projects",
          params: { org },
          search: { state: "deleted" },
        });
        await queryClient.invalidateQueries({ queryKey: keys.org(org) });
      },
      inline: true,
    },
  );
  const archived = Boolean(project.archivedAt);
  const mayArchive = project.can.includes("project.archive");
  const mayDelete = project.can.includes("project.delete");
  if (!mayArchive && !mayDelete) return null;
  return (
    <SettingsCard
      tone="danger"
      title={archived ? "Restore or delete" : "Archive or delete"}
      description={
        archived
          ? "Restoring resumes the checks archiving paused. Deleting removes the project, and it can be restored for 30 days before it is purged."
          : "Archiving stops everything and keeps it, read only, for a product that is retired but whose history matters. Deleting removes it, and it can be restored for 30 days before it is purged."
      }
      error={archive.error ?? remove.error}
      errorTitle="Not changed"
      actions={
        <>
          {mayArchive &&
            (archived ? (
              <Button
                variant="outline"
                size="sm"
                disabled={unarchive.isPending}
                onClick={() => unarchive.mutate(undefined)}
              >
                <ArchiveRestore /> Restore
              </Button>
            ) : (
              <ConfirmDialog
                title={`Archive ${project.name}?`}
                description="Its checks pause and nothing in it runs: deploys, its tunnels and its CI trust policies are refused, and every page reads only. Its history and retention stay as they are."
                action="Archive project"
                destructive={false}
                onConfirm={() => archive.mutateAsync(undefined)}
              >
                <Button variant="outline" size="sm">
                  <Archive /> Archive
                </Button>
              </ConfirmDialog>
            ))}
          {mayDelete && (
            <ConfirmDialog
              title={`Delete ${project.name}?`}
              description="It leaves every list and link now, nothing in it runs, and its slugs are free for other projects. Its admins can restore it from All projects for 30 days; then it is purged with its stored artifacts."
              body={<Impact org={org} project={project} />}
              action="Delete project"
              confirmText={project.slug}
              onConfirm={() => remove.mutateAsync(undefined)}
            >
              <Button variant="destructive" size="sm">
                Delete project
              </Button>
            </ConfirmDialog>
          )}
        </>
      }
    />
  );
}

/** The slugs a project had before, each with Release, under its slug field. */
export function PreviousSlugs({ org, project, admin }: { org: string; project: Project; admin: boolean }) {
  const release = useAction(
    (slug: string) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/slugs/{slug}", {
          params: { path: { org, project: project.id, slug } },
        }),
      ),
    {
      success: "Slug released",
      invalidates: [[...keys.org(org), "projects"]],
      inline: true,
    },
  );
  if (project.aliases.length === 0) return null;
  return (
    <div className="flex flex-col gap-2">
      <p className="type-label text-muted-foreground">Previous slugs</p>
      <ul className="flex flex-col divide-y rounded-md border">
        {project.aliases.map((alias) => (
          <li key={alias.slug} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2">
            <span className="font-mono">{alias.slug}</span>
            <span className="type-meta text-muted-foreground">
              replaced on{" "}
              <time dateTime={alias.since} suppressHydrationWarning>
                {day(alias.since)}
              </time>
            </span>
            {admin && (
              <ConfirmDialog
                title={`Release ${alias.slug}?`}
                description={`Links, deploy files and CI jobs that name ${alias.slug} stop reaching ${project.name}, and another project may take it.`}
                action="Release slug"
                onConfirm={() => release.mutateAsync(alias.slug)}
              >
                <Button variant="ghost" size="sm" className="ml-auto">
                  Release
                </Button>
              </ConfirmDialog>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}

type Deleted = Schemas["DeletedProject"];

/**
 * Restores a deleted project, asking for a new slug first when another
 * project took its own meanwhile.
 */
export function RestoreProject({ org, project }: { org: string; project: Deleted }) {
  const navigate = useNavigate();
  const [asking, setAsking] = useState(false);
  const [slug, setSlug] = useState(`${project.slug}-2`);
  const restore = (body: { slug?: string }) =>
    unwrap(
      api.POST("/api/v1/orgs/{org}/deleted-projects/{id}/restore", {
        params: { path: { org, id: project.id } },
        body,
      }),
    );
  const options = {
    success: (restored: Project) => `${restored.name} restored`,
    invalidates: [keys.org(org)],
    onSuccess: (restored: Project) =>
      void navigate({
        to: "/$org/$project",
        params: { org, project: restored.slug },
      }),
  };
  const now = useAction(restore, options);
  // The dialog's own submit, so its failure shows in the dialog.
  const renamed = useAction(restore, { ...options, inline: true });
  if (!project.slugTaken) {
    return (
      <Button variant="outline" size="sm" disabled={now.isPending} onClick={() => now.mutate({})}>
        <ArchiveRestore /> Restore
      </Button>
    );
  }
  return (
    <FormDialog
      open={asking}
      onOpenChange={setAsking}
      trigger={
        <Button variant="outline" size="sm">
          <ArchiveRestore /> Restore…
        </Button>
      }
      title={`Restore ${project.name}`}
      description={`Another project took ${project.slug} while this one was deleted, so it comes back under another slug.`}
      size="sm"
      submitLabel="Restore project"
      errorTitle="Not restored"
      onSubmit={() => renamed.mutateAsync({ slug })}
    >
      <Field>
        <FieldLabel htmlFor={`restore-${project.id}`}>Slug</FieldLabel>
        <DialogField name="slug">
          {(error) => (
            <InputGroup>
              <InputGroupAddon>
                <InputGroupText className="font-mono">/{org}/</InputGroupText>
              </InputGroupAddon>
              <InputGroupInput
                id={`restore-${project.id}`}
                value={slug}
                onChange={(event) => setSlug(event.target.value.toLowerCase().replace(/\s+/g, "-"))}
                spellCheck={false}
                autoCapitalize="none"
                className="font-mono"
                aria-invalid={Boolean(error) || undefined}
              />
            </InputGroup>
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

/** The days left before a deleted project is purged, at least zero. */
export function daysLeft(project: Deleted, now = Date.now()) {
  return Math.max(0, Math.ceil((new Date(project.purgeAt).getTime() - now) / 86_400_000));
}

/** Leaving the organization, on the account page; its last owner is refused. */
export function LeaveOrganization({ org, name }: { org: string; name: string }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const leave = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/leave", { params: { path: { org } } })), {
    success: `You left ${name}`,
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: meQuery.queryKey });
      await navigate({ to: "/" });
    },
    inline: true,
  });
  return (
    <SettingsCard
      tone="danger"
      title={`Leave ${name}`}
      description="You lose every project in it at once, and need an invitation to come back. Your account and your other organizations stay."
      hint="An organization keeps at least one owner: its only owner makes someone else an owner first."
      actions={
        <ConfirmDialog
          title={`Leave ${name}?`}
          description="You lose access to its projects, checks and incidents now. An admin can invite you again."
          action="Leave organization"
          onConfirm={() => leave.mutateAsync(undefined)}
        >
          <Button variant="destructive" size="sm">
            Leave organization
          </Button>
        </ConfirmDialog>
      }
    />
  );
}
