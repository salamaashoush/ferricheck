import { Link, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { apiKeysQuery, keys, projectsQuery } from "#/api/queries";
import { scopeSummary } from "#/lib/scopes";
import type { Scope } from "#/lib/scopes";
import { ScopePicker } from "#/components/app/scope-picker";
import { SegmentedControl } from "#/components/app/toolbar";
import { ProjectGrants, grantText } from "#/components/app/project-grants";
import type { Grant } from "#/components/app/project-grants";
import { RolePicker, bodyOf, choiceOf, roleDescription, roleText, useCustomRoles } from "#/components/app/roles";
import type { CustomRole, RoleChoice } from "#/components/app/roles";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { Errors } from "#/components/app/check-form/shared";
import { ConfirmDialog, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { retireServerError, useAppForm } from "#/components/app/form";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { SecretReveal } from "#/components/app/secret-reveal";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/settings/api-keys")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(apiKeysQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  staticData: { crumb: "API keys" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: ApiKeys,
});

const EXPIRY = [
  { value: "7", label: "In 7 days" },
  { value: "30", label: "In 30 days" },
  { value: "90", label: "In 90 days" },
  { value: "365", label: "In a year" },
  { value: "never", label: "Never" },
] as const;

type KeyValues = {
  name: string;
  role: RoleChoice;
  limit: "role" | "scopes";
  scopes: Scope[];
  projects: Grant[];
  expiry: (typeof EXPIRY)[number]["value"];
};

const KEY_ROLES: { value: Schemas["Role"]; text: string; description: string }[] = [
  { value: "admin", text: "Admin", description: "Every setting, and admin of every project." },
  { value: "member", text: "Member", description: "Works in every project open to members." },
  { value: "viewer", text: "Viewer", description: "Reads every project open to the organization." },
  { value: "guest", text: "Guest", description: "Reaches only the projects picked below." },
];

function expiresAt(expiry: KeyValues["expiry"]): string | null {
  return expiry === "never" ? null : new Date(Date.now() + Number(expiry) * 86_400_000).toISOString();
}

function Expiry({ iso }: { iso: string | null | undefined }) {
  if (!iso) return <span className="text-faint">Never</span>;
  if (new Date(iso).getTime() <= Date.now())
    return (
      <span className="text-bad-foreground" suppressHydrationWarning>
        Expired <Timestamp iso={iso} />
      </span>
    );
  return <Timestamp iso={iso} className="text-muted-foreground" />;
}

/** A key's role, its scopes in short when it has its own, and its memberships. */
function Access({
  apiKey,
  projectName,
  custom,
}: {
  apiKey: Schemas["ApiKey"];
  projectName: (id: string) => string;
  custom: CustomRole[];
}) {
  const shown = apiKey.scoped ? scopeSummary(apiKey.scopes) : [];
  const scopes = shown.length <= 2 ? shown.join(", ") : `${shown.slice(0, 2).join(", ")} +${shown.length - 2}`;
  const role = apiKey.customRoleId
    ? roleText(choiceOf(apiKey.role, apiKey.customRoleId), custom)
    : statusLabel(apiKey.role);
  const label = apiKey.scoped ? `${role}: ${scopes}` : role;
  const memberOf = apiKey.projects.map((grant) => `${projectName(grant.projectId)} (${grantText(grant, custom)})`);
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className="block min-w-0 truncate text-muted-foreground">
          {label}
          {memberOf.length > 0 && (
            <span className="text-faint">
              {" "}
              in {memberOf.length === 1 ? projectName(apiKey.projects[0]!.projectId) : `${memberOf.length} projects`}
            </span>
          )}
        </span>
      </TooltipTrigger>
      <TooltipContent className="max-w-72">
        {apiKey.scoped ? apiKey.scopes.join(", ") : `Every scope its role and memberships hold`}
        {memberOf.length > 0 ? `. Member of ${memberOf.join(", ")}.` : "."}
      </TooltipContent>
    </Tooltip>
  );
}

function CreateKeyDialog({
  org,
  projects,
  custom,
  open,
  onOpenChange,
  onCreated,
}: {
  org: string;
  projects: Schemas["Project"][];
  custom: CustomRole[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (token: string) => void;
}) {
  const queryClient = useQueryClient();
  const [token, setToken] = useState<string>();
  const form = useAppForm({
    defaultValues: {
      name: "",
      role: "member",
      limit: "role",
      scopes: ["checks:read"],
      projects: [],
      expiry: "90",
    } as KeyValues,
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: ({ value }) => {
        const fields: Partial<Record<keyof KeyValues, string>> = {};
        if (!value.name.trim()) fields.name = "Name the key after what uses it.";
        if (value.limit === "scopes" && value.scopes.length === 0) fields.scopes = "Pick at least one scope.";
        return Object.keys(fields).length > 0 ? { fields } : undefined;
      },
    },
    onSubmit: async ({ value }) => {
      const created = await unwrap(
        api.POST("/api/v1/orgs/{org}/api-keys", {
          params: { path: { org } },
          body: {
            name: value.name,
            ...bodyOf(value.role),
            ...(value.limit === "scopes" ? { scopes: value.scopes } : {}),
            projects: value.projects,
            expiresAt: expiresAt(value.expiry),
          },
        }),
      );
      await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "api-keys"] });
      setToken(created.token);
      onCreated(created.token);
    },
  });
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setToken(undefined);
      }}
      size="lg"
      title={token ? "Copy your new key" : "Create an API key"}
      description={
        token
          ? "Store it where the CI job, script or agent can read it."
          : "A key acts in this organization only, with its role, memberships and scopes, until it expires or you revoke it."
      }
      submitLabel="Create key"
      errorTitle="Key not created"
      form={form}
      onSubmit={() => KEEP_OPEN}
      fieldOf={(field) => (field === "expiresAt" ? "expiry" : field)}
      result={token && <SecretReveal title="Your new key" value={token} />}
    >
      <form.AppField name="name">
        {(field) => <field.TextField label="Name" placeholder="GitHub Actions" autoComplete="off" />}
      </form.AppField>
      <form.Field name="role">
        {(field) => (
          <Field>
            <FieldLabel>Organization role</FieldLabel>
            <RolePicker
              value={field.state.value}
              onChange={field.handleChange}
              builtIn={KEY_ROLES}
              custom={custom}
              label="Organization role"
              className="sm:w-48"
            />
            <FieldDescription>
              {KEY_ROLES.find((r) => r.value === field.state.value)?.description ??
                roleDescription(field.state.value, custom)}
            </FieldDescription>
          </Field>
        )}
      </form.Field>
      <form.Field name="projects">
        {(field) => (
          <ProjectGrants
            projects={projects}
            value={field.state.value}
            onChange={field.handleChange}
            custom={custom}
            description="Optional. In these projects the key holds the role picked, above what its organization role gives."
          />
        )}
      </form.Field>
      <form.Field name="limit">
        {(field) => (
          <Field>
            <FieldLabel>Scopes</FieldLabel>
            <SegmentedControl
              label="Scopes"
              value={field.state.value}
              onChange={field.handleChange}
              items={[
                { value: "role", label: "Every scope it holds" },
                { value: "scopes", label: "Only some" },
              ]}
            />
            <FieldDescription>
              {field.state.value === "scopes"
                ? "Only the routes and MCP tools the scopes cover, wherever its role reaches; writing includes reading."
                : "Everything its role and memberships allow, as a person holding them would."}
            </FieldDescription>
          </Field>
        )}
      </form.Field>
      <form.Subscribe selector={(state) => state.values.limit}>
        {(limit) =>
          limit === "scopes" && (
            <form.Field name="scopes">
              {(field) => (
                <FieldSet data-invalid={field.state.meta.errors.length > 0 || undefined}>
                  <FieldLegend variant="label">Allowed scopes</FieldLegend>
                  <ScopePicker value={field.state.value} onChange={field.handleChange} />
                  <Errors meta={field.state.meta} />
                </FieldSet>
              )}
            </form.Field>
          )
        }
      </form.Subscribe>
      <div className="grid gap-4 sm:grid-cols-2">
        <form.Field name="expiry">
          {(field) => (
            <Field data-invalid={field.state.meta.errors.length > 0 || undefined}>
              <FieldLabel>Expires</FieldLabel>
              <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as KeyValues["expiry"])}>
                <SelectTrigger aria-label="Expires" aria-invalid={field.state.meta.errors.length > 0}>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {EXPIRY.map((option) => (
                    <SelectItem key={option.value} value={option.value}>
                      {option.label}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              {field.state.meta.errors.length > 0 ? (
                <Errors meta={field.state.meta} />
              ) : (
                <FieldDescription>
                  {field.state.value === "never"
                    ? "Works until revoked. Prefer an expiry for keys stored in CI."
                    : "Create a new key before then; an expired key stops working."}
                </FieldDescription>
              )}
            </Field>
          )}
        </form.Field>
      </div>
    </FormDialog>
  );
}

function ApiKeys() {
  const { org } = Route.useParams();
  const { data: apiKeys } = useSuspenseQuery(apiKeysQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const projectName = (id: string) => projects.find((p) => p.id === id)?.name ?? "Deleted project";
  const custom = useCustomRoles(org);
  const [creating, setCreating] = useCreateDialog();
  const [token, setToken] = useState<string>();
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/api-keys/{id}", { params: { path: { org, id } } })),
    { success: "Key revoked", invalidates: [[...keys.org(org), "api-keys"]], inline: true },
  );
  const create = (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> Create key
    </Button>
  );
  return (
    <>
      <PageHeader
        title="API keys"
        description={
          <>
            For CI, scripts and coding agents: send{" "}
            <code className="font-mono type-meta">Authorization: Bearer fck_…</code>. See the{" "}
            <Link to="/docs/api" className="text-link hover:underline">
              API reference
            </Link>
            , and <DocsLink to="/docs/administer/api-keys">what each scope allows</DocsLink>.
          </>
        }
      />
      <SettingsCard
        id="keys"
        title="Keys"
        description="Revoke a key the moment it may have leaked; anything using it stops at once."
        headerActions={apiKeys.length > 0 && create}
        hint={`${apiKeys.length} ${apiKeys.length === 1 ? "key" : "keys"}`}
        list={
          <DataTable
            bare
            label="API keys"
            rows={apiKeys}
            rowKey={(key) => key.id}
            empty={
              <EmptyState
                icon={KeyRound}
                title="No API keys yet"
                description="A key lets CI, a script or a coding agent call ferricheck's API with the scopes you pick."
                action={create}
              />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (key) => <span className="truncate font-medium">{key.name}</span>,
              },
              {
                id: "key",
                header: "Key",
                hideBelow: "sm",
                cell: (key) => <span className="font-mono type-meta text-faint">{key.prefix}…</span>,
              },
              {
                id: "access",
                header: "Access",
                cell: (key) => <Access apiKey={key} projectName={projectName} custom={custom} />,
              },
              {
                id: "used",
                header: "Last used",
                align: "end",
                hideBelow: "md",
                cell: (key) =>
                  key.lastUsedAt ? (
                    <Timestamp iso={key.lastUsedAt} className="text-muted-foreground" />
                  ) : (
                    <span className="text-faint">Never</span>
                  ),
              },
              {
                id: "expires",
                header: "Expires",
                align: "end",
                cell: (key) => <Expiry iso={key.expiresAt} />,
              },
              {
                id: "revoke",
                header: <span className="sr-only">Revoke</span>,
                width: "w-10",
                cell: (key) => (
                  <ConfirmDialog
                    title={`Revoke ${key.name}?`}
                    description="Anything using it stops working at once."
                    action="Revoke key"
                    onConfirm={() => revoke.mutateAsync(key.id)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Revoke ${key.name}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                ),
              },
            ]}
          />
        }
      />
      <SettingsCard
        id="agents"
        title="Coding agents and CI"
        description={
          <>
            Agents reach ferricheck over MCP at <code className="font-mono type-meta">/mcp</code> with a key, or without
            one by signing in when the agent asks (see{" "}
            <Link to="/$org/settings/agents" params={{ org }} className="text-link hover:underline">
              Connected agents
            </Link>
            ); CI syncs checks declared in a repository with{" "}
            <code className="font-mono type-meta">ferricheck deploy</code>.
          </>
        }
      >
        <div className="flex flex-col gap-2">
          <CodeBlock
            label="Copy MCP command"
            code={`claude mcp add --transport http ferricheck ${origin}/mcp \\
  --header "Authorization: Bearer ${token ?? "fck_..."}"`}
          />
          <CodeBlock
            label="Copy deploy command"
            code={`FERRICHECK_URL=${origin} FERRICHECK_ORG=${org} FERRICHECK_API_KEY=fck_... ferricheck deploy`}
          />
        </div>
      </SettingsCard>

      <CreateKeyDialog
        org={org}
        projects={projects}
        custom={custom}
        open={creating}
        onOpenChange={setCreating}
        onCreated={setToken}
      />
    </>
  );
}
