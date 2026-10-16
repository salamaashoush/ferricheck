import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { apiKeysQuery, keys } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { Page, PageHeader } from "#/components/app/page";
import { SecretReveal } from "#/components/app/secret-reveal";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/api-keys")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(apiKeysQuery(params.org)),
  head: () => ({ meta: [{ title: "API keys · ferricheck" }] }),
  component: ApiKeys,
});

function ApiKeys() {
  const { org } = Route.useParams();
  const { data: apiKeys } = useSuspenseQuery(apiKeysQuery(org));
  const [name, setName] = useState("");
  const [role, setRole] = useState<Schemas["Role"]>("member");
  const [token, setToken] = useState<string>();
  const invalidates = [[...keys.org(org), "api-keys"]];
  const origin = typeof window === "undefined" ? "https://ferricheck.example.com" : window.location.origin;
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
    <Page className="max-w-4xl">
      <PageHeader
        title="API keys"
        description={
          <>
            For CI, scripts and coding agents: send <code>Authorization: Bearer fck_…</code>. See the{" "}
            <a href="/api/docs" target="_blank" rel="noreferrer" className="underline">
              API reference
            </a>
            .
          </>
        }
      />
      <div className="flex flex-col gap-6">
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Create a key</CardTitle>
            <CardDescription>A key acts with its role in this organization only.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            {token && <SecretReveal title="Your new key" value={token} />}
            <form
              method="post"
              className="flex flex-wrap gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (name.trim()) create.mutate(undefined);
              }}
            >
              <Input
                placeholder="GitHub Actions"
                value={name}
                onChange={(e) => setName(e.target.value)}
                className="min-w-48 flex-1"
              />
              <Select value={role} onValueChange={(v) => setRole(v as Schemas["Role"])}>
                <SelectTrigger className="w-32">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="admin">Admin</SelectItem>
                  <SelectItem value="member">Member</SelectItem>
                  <SelectItem value="viewer">Viewer</SelectItem>
                </SelectContent>
              </Select>
              <Button type="submit" disabled={!name.trim() || create.isPending}>
                <Plus /> Create
              </Button>
            </form>
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Coding agents and CI</CardTitle>
            <CardDescription>
              Agents reach ferricheck over MCP at <code>/mcp</code> with a key; CI syncs checks declared in a repository
              with <code>ferricheck deploy</code>.
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-2">
            <pre className="overflow-x-auto rounded-md bg-muted p-3 font-mono text-xs">
              {`claude mcp add --transport http ferricheck ${origin}/mcp \\
  --header "Authorization: Bearer ${token ?? "fck_..."}"`}
            </pre>
            <pre className="overflow-x-auto rounded-md bg-muted p-3 font-mono text-xs">
              {`FERRICHECK_URL=${origin} FERRICHECK_ORG=${org} FERRICHECK_API_KEY=fck_... ferricheck deploy`}
            </pre>
          </CardContent>
        </Card>
        <Card>
          <CardContent>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Name</TableHead>
                  <TableHead>Key</TableHead>
                  <TableHead>Role</TableHead>
                  <TableHead>Last used</TableHead>
                  <TableHead className="w-10" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {apiKeys.map((key) => (
                  <TableRow key={key.id}>
                    <TableCell className="font-medium">{key.name}</TableCell>
                    <TableCell className="font-mono text-xs text-muted-foreground">{key.prefix}…</TableCell>
                    <TableCell>
                      <Badge variant="outline" className="capitalize">
                        {key.role}
                      </Badge>
                    </TableCell>
                    <TableCell className="text-muted-foreground">
                      {key.lastUsedAt ? ago(key.lastUsedAt) : "never"}
                    </TableCell>
                    <TableCell>
                      <Confirm
                        title={`Revoke ${key.name}?`}
                        description="Anything using it stops working at once."
                        action="Revoke"
                        onConfirm={() => revoke.mutate(key.id)}
                      >
                        <Button variant="ghost" size="icon-sm" aria-label="Revoke">
                          <Trash2 />
                        </Button>
                      </Confirm>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
