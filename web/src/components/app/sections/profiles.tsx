import { Link, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useQueryClient } from "@tanstack/react-query";
import { Eraser, Pencil, Plus, Trash2, UserRoundCheck } from "lucide-react";
import { useState } from "react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { browserProfilesQuery, keys, orgBrowserProfilesQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { useAppForm } from "#/components/app/form";
import { size } from "#/components/app/run/common";
import { NewInProject, ProjectFilter, projectColumn, useProjectNames } from "#/components/app/scope";
import { Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { facetOf } from "#/lib/search";
import type { ProjectListSearch } from "#/lib/search";

type Profile = Schemas["BrowserProfile"];

/** What a profile holds, in words: empty until a session first writes it back. */
function holds(profile: Profile): string {
  if (profile.size === 0) return "Empty; the next session on it starts signed out";
  const { cookies = 0, origins = 0, hosts = [] } = profile.summary;
  const what = `${cookies} ${cookies === 1 ? "cookie" : "cookies"}, ${origins} ${origins === 1 ? "origin" : "origins"}`;
  return hosts.length > 0 ? `${what} for ${hosts.slice(0, 3).join(", ")}${hosts.length > 3 ? " and more" : ""}` : what;
}

/**
 * Browser profiles: sign-ins a session starts from and writes back when it
 * ends, so the next one starts where it left off. A project's, or with
 * `project` null every reached project's, with a Project facet.
 */
export function ProfilesPanel({
  org,
  project,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  search: ProjectListSearch;
  onSearch: (patch: Partial<ProjectListSearch>) => void;
}) {
  const rights = useRights(org);
  const navigate = useNavigate();
  const names = useProjectNames(org);
  const facet = facetOf(project, search.project);
  const own = useQuery({ ...browserProfilesQuery(org, project ?? ""), enabled: Boolean(project) });
  const across = useInfiniteQuery({ ...orgBrowserProfilesQuery(org, facet), enabled: !project });
  const rows = project ? own.data : across.data?.pages.flatMap((page) => page.items);
  const list = project ? own : across;
  const [creating, setCreating] = useCreateDialog();
  const [renaming, setRenaming] = useState<Profile | null>(null);
  const manage = (profile: Profile) => rights.project(profile.projectSlug, "sessions.run");
  const invalidates = [[...keys.sessions(org), "profiles"]];
  const clear = useAction(
    (profile: Profile) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}/clear", {
          params: { path: { org, project: profile.projectSlug, id: profile.id } },
        }),
      ),
    { success: (_, profile) => `${profile.name} cleared`, invalidates, inline: true },
  );
  const remove = useAction(
    (profile: Profile) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}", {
          params: { path: { org, project: profile.projectSlug, id: profile.id } },
        }),
      ),
    { success: (_, profile) => `${profile.name} deleted`, invalidates, inline: true },
  );
  const add = (
    <NewInProject
      org={org}
      project={project}
      action="sessions.run"
      label="New profile"
      icon={<Plus />}
      size="sm"
      open={(chosen) =>
        chosen === project
          ? setCreating(true)
          : void navigate({
              to: "/$org/$project/sessions/profiles",
              params: { org, project: chosen },
              search: { create: true },
            })
      }
    />
  );
  const busy = (profile: Profile) => (profile.inUseBy ? "A session is writing it; end that session first." : undefined);
  const columns: Column<Profile>[] = [
    {
      id: "name",
      header: "Name",
      width: "w-56 max-w-56",
      cell: (profile) => <Truncate className="font-mono type-meta font-medium">{profile.name}</Truncate>,
    },
    ...(project ? [] : [projectColumn<Profile>(org, names, (profile) => profile.projectSlug)]),
    {
      id: "holds",
      header: "Holds",
      grow: true,
      hideBelow: "sm",
      cell: (profile) => <Truncate className="text-muted-foreground">{holds(profile)}</Truncate>,
    },
    {
      id: "use",
      header: "In use",
      width: "w-40",
      cell: (profile) =>
        profile.inUseBy ? (
          <Link
            to="/$org/$project/sessions/$sessionId"
            params={{ org, project: profile.projectSlug, sessionId: profile.inUseBy.sessionId }}
            className="min-w-0"
          >
            <Badge variant="secondary" className="max-w-full truncate">
              {profile.inUseBy.sessionName ?? "Live session"}
            </Badge>
          </Link>
        ) : (
          <span className="text-faint">Free</span>
        ),
    },
    {
      id: "size",
      header: "Size",
      align: "end",
      hideBelow: "xl",
      cell: (profile) => <span className="text-muted-foreground tabular-nums">{size(profile.size)}</span>,
    },
    {
      id: "saved",
      header: "Saved",
      align: "end",
      hideBelow: "md",
      cell: (profile) =>
        profile.savedAt ? (
          <Timestamp iso={profile.savedAt} className="text-muted-foreground" />
        ) : (
          <span className="text-faint">Never</span>
        ),
    },
    ...((rows ?? []).some(manage)
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-28",
            cell: (profile: Profile) =>
              manage(profile) && (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Rename ${profile.name}`}
                    onClick={() => setRenaming(profile)}
                  >
                    <Pencil />
                  </Button>
                  <ConfirmDialog
                    title={`Clear ${profile.name}?`}
                    description={
                      busy(profile) ??
                      "Its cookies and storage are forgotten, so the next session on it starts signed out."
                    }
                    action="Clear profile"
                    onConfirm={() => clear.mutateAsync(profile)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Clear ${profile.name}`}>
                      <Eraser />
                    </Button>
                  </ConfirmDialog>
                  <ConfirmDialog
                    title={`Delete ${profile.name}?`}
                    description={busy(profile) ?? "Its sign-in is gone for good; sessions that used it keep its name."}
                    action="Delete profile"
                    onConfirm={() => remove.mutateAsync(profile)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Delete ${profile.name}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                </div>
              ),
          },
        ]
      : []),
  ];
  const listed = (rows?.length ?? 0) > 0;
  return (
    <>
      <PanelToolbar
        description={
          project
            ? "Sign-ins a session starts from and writes back when it ends, so an agent stays signed in from one session to the next. One session writes a profile at a time; others may start from it read only."
            : "Each project's browser profiles: sign-ins its sessions start from and write back when they end."
        }
      >
        {!project && <ProjectFilter org={org} value={facet} onChange={(value) => onSearch({ project: value })} />}
        {listed && add}
      </PanelToolbar>
      <DataTable
        label="Browser profiles"
        rows={rows}
        loading={list.isPending}
        error={list.error}
        onRetry={() => void list.refetch()}
        rowKey={(profile) => profile.id}
        columns={columns}
        footer={
          !project &&
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!across.hasNextPage}
              loading={across.isFetchingNextPage}
              onLoad={() => void across.fetchNextPage()}
            />
          )
        }
        empty={
          facet.length > 0 ? (
            <EmptyState
              title="No profiles in these projects."
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({ project: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={UserRoundCheck}
              title="No profiles yet"
              description="Open a session with a profile, or make one here: the session's sign-in is kept for the next."
              action={add}
            />
          )
        }
      />
      {project && creating && <ProfileDialog org={org} project={project} onOpenChange={setCreating} />}
      {renaming && (
        <ProfileDialog
          key={renaming.id}
          org={org}
          project={renaming.projectSlug}
          profile={renaming}
          onOpenChange={(open) => !open && setRenaming(null)}
        />
      )}
    </>
  );
}

/** Name a new profile, or rename one. */
function ProfileDialog({
  org,
  project,
  profile,
  onOpenChange,
}: {
  org: string;
  project: string;
  profile?: Profile;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const form = useAppForm({
    defaultValues: { name: profile?.name ?? "" },
    validators: {
      onSubmit: z.object({
        name: z
          .string()
          .trim()
          .min(1, "Name the profile")
          .regex(/^[A-Za-z0-9._-]+$/, "Use letters, digits, -, _ and ."),
      }),
    },
    onSubmit: async ({ value }) => {
      const name = value.name.trim();
      await unwrap(
        profile
          ? api.PATCH("/api/v1/orgs/{org}/projects/{project}/browser-profiles/{id}", {
              params: { path: { org, project, id: profile.id } },
              body: { name },
            })
          : api.POST("/api/v1/orgs/{org}/projects/{project}/browser-profiles", {
              params: { path: { org, project } },
              body: { name },
            }),
      );
      await queryClient.invalidateQueries({ queryKey: [...keys.sessions(org), "profiles"] });
      onOpenChange(false);
    },
  });
  return (
    <FormDialog
      open
      onOpenChange={onOpenChange}
      title={profile ? `Rename ${profile.name}` : "New profile"}
      description={
        profile
          ? "Sessions name it by its new name from now on."
          : "Empty until a session on it signs in and ends, which writes its sign-in back."
      }
      submitLabel={profile ? "Rename profile" : "Create profile"}
      errorTitle={profile ? "Profile not renamed" : "Profile not created"}
      form={form}
    >
      <form.AppField name="name">
        {(field) => <field.TextField label="Name" placeholder="shop-admin" autoComplete="off" />}
      </form.AppField>
    </FormDialog>
  );
}
