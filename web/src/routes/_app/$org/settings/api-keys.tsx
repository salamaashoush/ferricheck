import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { apiKeysQuery, keys } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/settings/api-keys")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(apiKeysQuery(params.org)),
  staticData: { crumb: "API keys" },
  head: () => ({ meta: [{ title: "API keys · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: ApiKeys,
});

function ApiKeys() {
  const { org } = Route.useParams();
  const { data: apiKeys } = useSuspenseQuery(apiKeysQuery(org));
  const [name, setName] = useState("");
  const [role, setRole] = useState<Schemas["Role"]>("member");
  const [token, setToken] = useState<string>();
  const invalidates = [[...keys.org(org), "api-keys"]];
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/api-keys", {
          params: { path: { org } },
          body: { name, role, expiresAt: null },
        }),
      ),
    {
      invalidates,
      onSuccess: (created) => {
        setToken(created.token);
        setName("");
      },
    },
  );
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/api-keys/{id}", { params: { path: { org, id } } })),
    {
      success: "Key revoked",
      invalidates,
    },
  );
  return (
    <Narrow>
      <PageHeader
        title="API keys"
        description={
          <>
            For CI, scripts and coding agents: send{" "}
            <code className="font-mono type-meta">Authorization: Bearer fck_…</code>. See the{" "}
            <a href="/api/docs" target="_blank" rel="noreferrer" className="text-link hover:underline">
              API reference
            </a>
            .
          </>
        }
      />
      <form
        method="post"
        onSubmit={(event) => {
          event.preventDefault();
          if (name.trim()) create.mutate(undefined);
        }}
      >
        <FormSection
          title="Create a key"
          description="A key acts with its role in this organization only."
          actions={
            <Button type="submit" size="sm" disabled={!name.trim() || create.isPending}>
              <Plus /> Create key
            </Button>
          }
        >
          {token && <SecretReveal title="Your new key" value={token} />}
          <div className="grid gap-4 sm:grid-cols-[minmax(0,1fr)_160px]">
            <Field>
              <FieldLabel htmlFor="key-name">Name</FieldLabel>
              <Input
                id="key-name"
                placeholder="GitHub Actions"
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel>Role</FieldLabel>
              <Select value={role} onValueChange={(v) => setRole(v as Schemas["Role"])}>
                <SelectTrigger aria-label="Role">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="admin">Admin</SelectItem>
                  <SelectItem value="member">Member</SelectItem>
                  <SelectItem value="viewer">Viewer</SelectItem>
                </SelectContent>
              </Select>
            </Field>
          </div>
        </FormSection>
      </form>

      <Section
        id="agents"
        title="Coding agents and CI"
        description={
          <>
            Agents reach ferricheck over MCP at <code className="font-mono type-meta">/mcp</code> with a key; CI syncs
            checks declared in a repository with <code className="font-mono type-meta">ferricheck deploy</code>.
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
      </Section>

      <Section id="keys" title="Keys">
        <DataTable
          label="API keys"
          rows={apiKeys}
          rowKey={(key) => key.id}
          empty={
            <EmptyState
              icon={KeyRound}
              title="No API keys yet"
              description="Create one above for CI, a script or a coding agent."
            />
          }
          columns={[
            {
              id: "name",
              header: "Name",
              className: "max-w-0 w-full",
              cell: (key) => <span className="truncate font-medium">{key.name}</span>,
            },
            {
              id: "key",
              header: "Key",
              hideBelow: "sm",
              cell: (key) => <span className="font-mono type-meta text-faint">{key.prefix}…</span>,
            },
            {
              id: "role",
              header: "Role",
              cell: (key) => <span className="text-muted-foreground">{statusLabel(key.role)}</span>,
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
              id: "revoke",
              header: <span className="sr-only">Revoke</span>,
              width: "w-10",
              cell: (key) => (
                <Confirm
                  title={`Revoke ${key.name}?`}
                  description="Anything using it stops working at once."
                  action="Revoke key"
                  onConfirm={() => revoke.mutate(key.id)}
                >
                  <Button variant="ghost" size="icon-sm" aria-label={`Revoke ${key.name}`}>
                    <Trash2 />
                  </Button>
                </Confirm>
              ),
            },
          ]}
        />
      </Section>
    </Narrow>
  );
}
