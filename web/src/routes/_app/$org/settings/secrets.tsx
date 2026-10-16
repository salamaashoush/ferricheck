import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, projectsQuery, secretsQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { Page, PageHeader } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/settings/secrets")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(secretsQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Secrets · ferricheck" }] }),
  component: Secrets,
});

function Secrets() {
  const { org } = Route.useParams();
  const { data: secrets } = useSuspenseQuery(secretsQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [project, setProject] = useState("all");
  const [replacing, setReplacing] = useState<string>();
  const [replacement, setReplacement] = useState("");
  const invalidates = [[...keys.org(org), "secrets"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/secrets", {
          params: { path: { org } },
          body: {
            name: name.trim().toUpperCase(),
            value,
            projectId: project === "all" ? null : project,
          },
        }),
      ),
    {
      success: "Secret saved",
      invalidates,
      onSuccess: () => {
        setName("");
        setValue("");
      },
    },
  );
  const update = useAction(
    (id: string) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/secrets/{id}", {
          params: { path: { org, id } },
          body: { value: replacement },
        }),
      ),
    {
      success: "Secret replaced",
      invalidates,
      onSuccess: () => {
        setReplacing(undefined);
        setReplacement("");
      },
    },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id } } })),
    {
      success: "Secret deleted",
      invalidates,
    },
  );
  const projectName = new Map(projects.map((p) => [p.id, p.name]));
  return (
    <Page className="max-w-4xl">
      <PageHeader
        title="Secrets"
        description={
          <>
            Reference them as <code>{"{{NAME}}"}</code> in HTTP checks or <code>process.env.NAME</code> in browser
            checks. A runner receives only the secrets the check it runs mentions, and scrubs them from every result.
          </>
        }
      />
      <div className="flex flex-col gap-6">
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Add a secret</CardTitle>
            <CardDescription>Values are encrypted at rest and never shown again.</CardDescription>
          </CardHeader>
          <CardContent>
            <form
              method="post"
              className="flex flex-wrap gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (name.trim() && value) create.mutate(undefined);
              }}
            >
              <Input
                placeholder="API_TOKEN"
                value={name}
                onChange={(e) => setName(e.target.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_"))}
                className="w-48 font-mono"
              />
              <Input
                type="password"
                placeholder="Value"
                value={value}
                onChange={(e) => setValue(e.target.value)}
                className="min-w-48 flex-1"
                autoComplete="off"
              />
              <Select value={project} onValueChange={setProject}>
                <SelectTrigger className="w-44">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">Every project</SelectItem>
                  {projects.map((p) => (
                    <SelectItem key={p.id} value={p.id}>
                      {p.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Button type="submit" disabled={!name.trim() || !value || create.isPending}>
                <Plus /> Add
              </Button>
            </form>
          </CardContent>
        </Card>
        <Card>
          <CardContent>
            {secrets.length === 0 ? (
              <p className="py-6 text-center text-sm text-muted-foreground">No secrets yet.</p>
            ) : (
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Name</TableHead>
                    <TableHead>Scope</TableHead>
                    <TableHead>Updated</TableHead>
                    <TableHead />
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {secrets.map((secret) => (
                    <TableRow key={secret.id}>
                      <TableCell className="font-mono">
                        <span className="flex items-center gap-2">
                          <KeyRound className="size-3.5 text-muted-foreground" />
                          {secret.name}
                        </span>
                      </TableCell>
                      <TableCell className="text-muted-foreground">
                        {secret.projectId ? projectName.get(secret.projectId) : "Every project"}
                      </TableCell>
                      <TableCell className="text-muted-foreground">{ago(secret.updatedAt)}</TableCell>
                      <TableCell className="text-right">
                        {replacing === secret.id ? (
                          <form
                            method="post"
                            className="flex justify-end gap-2"
                            onSubmit={(event) => {
                              event.preventDefault();
                              if (replacement) update.mutate(secret.id);
                            }}
                          >
                            <Input
                              type="password"
                              autoFocus
                              placeholder="New value"
                              value={replacement}
                              onChange={(e) => setReplacement(e.target.value)}
                              className="w-48"
                            />
                            <Button type="submit" size="sm" disabled={!replacement}>
                              Save
                            </Button>
                          </form>
                        ) : (
                          <>
                            <Button variant="ghost" size="sm" onClick={() => setReplacing(secret.id)}>
                              Replace
                            </Button>
                            <Confirm
                              title={`Delete ${secret.name}?`}
                              description="Checks that use it will fail to authenticate."
                              onConfirm={() => remove.mutate(secret.id)}
                            >
                              <Button variant="ghost" size="icon-sm" aria-label="Delete">
                                <Trash2 />
                              </Button>
                            </Confirm>
                          </>
                        )}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            )}
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
