import { Link, createFileRoute, useNavigate, useRouter } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { billingQuery, keys, meQuery, orgQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { InputGroup, InputGroupAddon, InputGroupInput, InputGroupText } from "#/components/ui/input-group";
import { Switch } from "#/components/ui/switch";
import { useServerMeta } from "#/lib/meta";

export const Route = createFileRoute("/_app/$org/settings/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(orgQuery(params.org)),
  staticData: { crumb: "General" },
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

function MembersCreateProjects({
  org,
  organization,
  admin,
}: {
  org: string;
  organization: Organization;
  admin: boolean;
}) {
  const toggle = useAction(
    (on: boolean) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}", { params: { path: { org } }, body: { membersCreateProjects: on } })),
    {
      success: (updated) =>
        updated.membersCreateProjects ? "Members can create projects" : "Only admins create projects",
      invalidates: [[...keys.org(org), "detail"]],
    },
  );
  return (
    <SettingsCard
      title="Project creation"
      description="Who may start a project. Whoever creates one becomes its admin."
      hint={admin ? "Owners and admins can always create projects." : READ_ONLY}
    >
      <Field orientation="horizontal" className="justify-between">
        <div className="flex flex-col gap-1">
          <FieldLabel htmlFor="members-create-projects">Members can create projects</FieldLabel>
          <FieldDescription>Off, only owners and admins can.</FieldDescription>
        </div>
        <Switch
          id="members-create-projects"
          checked={organization.membersCreateProjects}
          disabled={!admin || toggle.isPending}
          onCheckedChange={(on) => toggle.mutate(on)}
        />
      </Field>
    </SettingsCard>
  );
}

function DeleteOrganization({ org, organization }: { org: string; organization: Organization }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const meta = useServerMeta();
  const billing = useQuery({ ...billingQuery(org), enabled: meta.billing || meta.plans });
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
          description={`This removes everything in the organization for good: checks, history, status pages and members. It cannot be undone.${
            billing.data?.source === "subscription"
              ? ` Its ${billing.data.plan.charAt(0).toUpperCase()}${billing.data.plan.slice(1)} subscription is cancelled at once: Stripe draws up a final invoice for browser minutes used up to the last full hour, and charges nothing after it.`
              : ""
          }`}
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
  const admin = organization.can.includes("organization.edit");
  return (
    <>
      <PageHeader
        title="General"
        description="Your organization's name, address, sign-in rules and who starts projects."
      />
      {organization.networkNeedsRecoveryCode && (
        <InlineAlert
          tone="warn"
          title="No owner holds a network recovery code."
          action={
            <Button size="sm" variant="outline" asChild>
              <Link to="/$org/settings/network" params={{ org }}>
                Get a recovery code
              </Link>
            </Button>
          }
        >
          The network allowlist is in force, and nobody it shuts out can reopen it until an owner takes one.
        </InlineAlert>
      )}
      <OrganizationName org={org} organization={organization} admin={admin} />
      <OrganizationUrl org={org} organization={organization} admin={admin} />
      <Security org={org} organization={organization} admin={admin} />
      <MembersCreateProjects org={org} organization={organization} admin={admin} />
      {organization.can.includes("organization.delete") && <DeleteOrganization org={org} organization={organization} />}
    </>
  );
}
