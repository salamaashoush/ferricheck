import { createFileRoute } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { apiKeysQuery, keys } from "#/api/queries";
import { Errors } from "#/components/app/check-form/shared";
import { Confirm } from "#/components/app/confirm";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection, clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export const Route = createFileRoute("/_app/$org/settings/api-keys")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(apiKeysQuery(params.org)),
  staticData: { crumb: "API keys" },
  head: () => ({ meta: [{ title: "API keys · ferricheck" }] }),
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

type KeyValues = { name: string; role: Schemas["Role"]; expiry: (typeof EXPIRY)[number]["value"] };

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

function ApiKeys() {
  const { org } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: apiKeys } = useSuspenseQuery(apiKeysQuery(org));
  const [token, setToken] = useState<string>();
  const [error, setError] = useState<string>();
  const invalidates = [[...keys.org(org), "api-keys"]];
  // The server cannot know the address the browser used; fill it in after hydration.
  const [origin, setOrigin] = useState("https://ferricheck.example.com");
  useEffect(() => setOrigin(window.location.origin), []);
  const form = useAppForm({
    defaultValues: { name: "", role: "member", expiry: "90" } as KeyValues,
    listeners: { onChange: retireServerError },
    validators: {
      onSubmit: ({ value }) =>
        value.name.trim() ? undefined : { fields: { name: "Name the key after what uses it." } },
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const created = await unwrap(
          api.POST("/api/v1/orgs/{org}/api-keys", {
            params: { path: { org } },
            body: { name: value.name, role: value.role, expiresAt: expiresAt(value.expiry) },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: invalidates[0] });
        setToken(created.token);
        form.reset();
      } catch (cause) {
        setError(placeError(form, cause, (field) => (field === "expiresAt" ? "expiry" : field)));
      }
    },
  });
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
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          clearServerErrors(form);
          void form.handleSubmit();
        }}
      >
        <FormSection
          title="Create a key"
          description="A key acts with its role in this organization only, until it expires or you revoke it."
          actions={
            <form.AppForm>
              <form.SubmitButton size="sm">
                <Plus /> Create key
              </form.SubmitButton>
            </form.AppForm>
          }
        >
          {token && <SecretReveal title="Your new key" value={token} />}
          {error && (
            <InlineAlert tone="bad" title="Key not created">
              {error}
            </InlineAlert>
          )}
          <form.AppField name="name">
            {(field) => <field.TextField label="Name" placeholder="GitHub Actions" autoComplete="off" />}
          </form.AppField>
          <div className="grid gap-4 sm:grid-cols-2">
            <form.Field name="role">
              {(field) => (
                <Field>
                  <FieldLabel>Role</FieldLabel>
                  <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Schemas["Role"])}>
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
              )}
            </form.Field>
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
