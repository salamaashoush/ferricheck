import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ExternalLink, Plus } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, statusPagesQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/status-pages/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(statusPagesQuery(params.org)),
  head: () => ({ meta: [{ title: "Status pages · ferricheck" }] }),
  component: StatusPages,
});

function StatusPages() {
  const { org } = Route.useParams();
  const navigate = useNavigate();
  const { data: pages } = useSuspenseQuery(statusPagesQuery(org));
  const [title, setTitle] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/status-pages", {
          params: { path: { org } },
          body: { title, description: "", published: false },
        }),
      ),
    {
      invalidates: [[...keys.org(org), "status-pages"]],
      onSuccess: (page) => void navigate({ to: "/$org/status-pages/$pageId", params: { org, pageId: page.id } }),
    },
  );
  return (
    <Page className="max-w-4xl">
      <PageHeader
        title="Status pages"
        description="A public page showing your users which parts of your service work, and what you are doing about the rest."
      />
      <div className="flex flex-col gap-4">
        {pages.map((page) => (
          <Card key={page.id} className="py-4">
            <CardHeader className="flex flex-row items-center justify-between px-4">
              <div>
                <CardTitle className="text-base">
                  <Link to="/$org/status-pages/$pageId" params={{ org, pageId: page.id }} className="hover:underline">
                    {page.title}
                  </Link>
                </CardTitle>
                <CardDescription>/status/{page.slug}</CardDescription>
              </div>
              <div className="flex items-center gap-2">
                <Badge variant={page.published ? "default" : "outline"}>{page.published ? "Published" : "Draft"}</Badge>
                {page.published && (
                  <Button variant="ghost" size="icon-sm" asChild>
                    <a href={`/status/${page.slug}`} target="_blank" rel="noreferrer" aria-label="Open">
                      <ExternalLink />
                    </a>
                  </Button>
                )}
              </div>
            </CardHeader>
          </Card>
        ))}
        <Card>
          <CardContent>
            <form
              method="post"
              className="flex gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                if (title.trim()) create.mutate(undefined);
              }}
            >
              <Input placeholder="Acme Status" value={title} onChange={(e) => setTitle(e.target.value)} />
              <Button type="submit" disabled={!title.trim() || create.isPending}>
                <Plus /> Create page
              </Button>
            </form>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
