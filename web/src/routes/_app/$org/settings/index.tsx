import { Link, createFileRoute, useNavigate, useRouter } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { FolderPlus, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, meQuery, orgQuery, projectsQuery } from "#/api/queries";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { InputGroup, InputGroupAddon, InputGroupInput, InputGroupText } from "#/components/ui/input-group";
import { Switch } from "#/components/ui/switch";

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

type Organization = Schemas["Organization"];

const READ_ONLY = "Only owners and admins can change this.";

function OrganizationName({ org, organization, admin }: { org: string; organization: Organization; admin: boolean }) {
  const router = useRouter();
  const queryClient = useQueryClient();
  const { draft, setDraft, dirty, commit } = useDraft(organization.name);
  const save = useAction(
    () => unwrap(api.PATCH("/api/v1/orgs/{org}", { params: { path: { org } }, body: { name: draft } })),
    {
      success: "Name saved",
      invalidates: [[...keys.org(org), "detail"]],
      onSuccess: async (updated) => {
        commit(updated.name);
        // The sidebar's switcher reads the organization's name from the route context.
        await queryClient.fetchQuery({ ...meQuery, staleTime: 0 });
        await router.invalidate();
      },
      inline: true,
    },
  );
  return (
    <SettingsCard
      title="Organization name"
      description="How the organization appears in alerts, emails and on status pages."
      hint={admin ? "Use 100 characters at most." : READ_ONLY}
      readOnly={!admin}
      save={{ dirty: dirty && draft.trim() !== "", pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Name not saved"
    >
      <Field>
        <FieldLabel htmlFor="org-name" className="sr-only">
          Organization name
        </FieldLabel>
        <Input
          id="org-name"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          maxLength={100}
          className="max-w-sm"
        />
      </Field>
    </SettingsCard>
  );
}

function OrganizationUrl({ org, organization, admin }: { org: string; organization: Organization; admin: boolean }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { draft, setDraft, dirty, commit } = useDraft(organization.slug);
  const [moved, setMoved] = useState<string>();
  // Navigates once the committed draft has rendered, so the page's leave
  // guard no longer counts this card as unsaved.
  useEffect(() => {
    if (moved && !dirty) void navigate({ to: "/$org/settings", params: { org: moved } });
  }, [moved, dirty, navigate]);
  const save = useAction(
    () => unwrap(api.PATCH("/api/v1/orgs/{org}", { params: { path: { org } }, body: { slug: draft } })),
    {
      success: "Address saved",
      onSuccess: async (updated) => {
        commit(updated.slug);
        // The organization's routes check membership against this; it must name the new address first.
        await queryClient.fetchQuery({ ...meQuery, staleTime: 0 });
        if (updated.slug !== org) setMoved(updated.slug);
      },
      inline: true,
    },
  );
  return (
    <SettingsCard
      title="Organization URL"
      description="The address of every page in this organization. Links in old alerts and bookmarks stop working when it changes."
      hint={admin ? "Lowercase letters, digits and dashes." : READ_ONLY}
      readOnly={!admin}
      save={{ dirty: dirty && draft.trim() !== "", pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Address not saved"
    >
      <Field>
        <FieldLabel htmlFor="org-slug" className="sr-only">
          Organization URL
        </FieldLabel>
        <InputGroup className="max-w-sm">
          <InputGroupAddon>
            <InputGroupText className="font-mono">/</InputGroupText>
          </InputGroupAddon>
          <InputGroupInput
            id="org-slug"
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

function Security({ org, organization, admin }: { org: string; organization: Organization; admin: boolean }) {
  const requireMfa = useAction(
    (on: boolean) => unwrap(api.PATCH("/api/v1/orgs/{org}", { params: { path: { org } }, body: { requireMfa: on } })),
    {
      success: (updated) =>
        updated.requireMfa ? "Two-factor authentication is now required" : "Two-factor authentication is optional",
      invalidates: [[...keys.org(org), "detail"]],
    },
  );
  return (
    <SettingsCard
      title="Two-factor authentication"
      description="Rules every member signs in under."
      hint={admin ? "Takes effect at each member's next request." : READ_ONLY}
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
    </SettingsCard>
  );
}

function NewProjectDialog({
  org,
  open,
  onOpenChange,
}: {
  org: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const add = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects", { params: { path: { org } }, body: { name } })),
    { success: (project) => `Created ${project.name}`, invalidates: [[...keys.org(org), "projects"]], inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setName("");
      }}
      title="New project"
      description="Group checks by product or team. Alerts, secrets and variables can be scoped to one."
      submitLabel="Create project"
      errorTitle="Project not created"
      submitDisabled={!name.trim()}
      onSubmit={() => add.mutateAsync(undefined)}
      size="sm"
    >
      <Field>
        <FieldLabel htmlFor="project-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="project-name"
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="Storefront"
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

function Projects({ org, admin }: { org: string; admin: boolean }) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [creating, setCreating] = useCreateDialog();
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{id}", { params: { path: { org, id } } })),
    { success: "Project deleted", invalidates: [[...keys.org(org), "projects"], keys.checks(org)], inline: true },
  );
  return (
    <>
      <SettingsCard
        id="projects"
        title="Projects"
        description="Group checks by product or team; alerts, secrets and variables can be scoped to one. Open a project for its values and environments."
        headerActions={
          admin && (
            <Button size="sm" variant="outline" onClick={() => setCreating(true)}>
              <Plus /> New project
            </Button>
          )
        }
        list={
          <DataTable
            bare
            label="Projects"
            rows={projects}
            rowKey={(p) => p.id}
            empty={
              <EmptyState icon={FolderPlus} title="No projects" description="Create one to start adding checks." />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (p) => (
                  <Link
                    to="/$org/settings/projects/$projectId"
                    params={{ org, projectId: p.id }}
                    className={`truncate font-medium ${rowLink}`}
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
                width: "w-12",
                cell: (p) =>
                  admin &&
                  projects.length > 1 && (
                    <ConfirmDialog
                      title={`Delete ${p.name}?`}
                      description={`Its ${p.checks} checks and their history are deleted too. This cannot be undone.`}
                      action="Delete project"
                      onConfirm={() => remove.mutateAsync(p.id)}
                    >
                      <Button variant="ghost" size="icon-sm" aria-label={`Delete ${p.name}`} className={aboveRowLink}>
                        <Trash2 />
                      </Button>
                    </ConfirmDialog>
                  ),
              },
            ]}
          />
        }
        hint={`${projects.length} ${projects.length === 1 ? "project" : "projects"}. The last one cannot be deleted.`}
      />
      {admin && <NewProjectDialog org={org} open={creating} onOpenChange={setCreating} />}
    </>
  );
}

function DeleteOrganization({ org, organization }: { org: string; organization: Organization }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const deleteOrg = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}", { params: { path: { org } } })), {
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: meQuery.queryKey });
      await navigate({ to: "/" });
    },
    inline: true,
  });
  return (
    <SettingsCard
      tone="danger"
      title="Delete organization"
      description="Every check, run, artifact and incident goes with it. Export what you need first, from the Data page."
      hint="Members, API keys and runners lose access at once, and the address becomes free for anyone."
      actions={
        <ConfirmDialog
          title={`Delete ${organization.name}?`}
          description="This removes everything in the organization for good: checks, history, status pages and members. It cannot be undone."
          action="Delete organization"
          confirmText={organization.slug}
          onConfirm={() => deleteOrg.mutateAsync(undefined)}
        >
          <Button variant="destructive" size="sm">
            Delete organization
          </Button>
        </ConfirmDialog>
      }
    />
  );
}

function General() {
  const { org } = Route.useParams();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = organization.role === "owner" || organization.role === "admin";
  return (
    <>
      <PageHeader title="General" description="Your organization's name, address, sign-in rules and projects." />
      <OrganizationName org={org} organization={organization} admin={admin} />
      <OrganizationUrl org={org} organization={organization} admin={admin} />
      <Security org={org} organization={organization} admin={admin} />
      <Projects org={org} admin={admin} />
      {organization.role === "owner" && <DeleteOrganization org={org} organization={organization} />}
    </>
  );
}
