import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ArrowDown, ArrowUp, ExternalLink, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksQuery, keys, noticesQuery, statusPageQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { StatusBadge } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/status-pages/$pageId")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(statusPageQuery(params.org, params.pageId)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Status page · ferricheck" }] }),
  component: StatusPageEditor,
});

const NOTICE_STATUS = ["investigating", "identified", "monitoring", "resolved", "scheduled"] as const;
const IMPACT = ["none", "minor", "major", "critical"] as const;

function Settings({ org, page }: { org: string; page: Schemas["StatusPageDetail"] }) {
  const [title, setTitle] = useState(page.title);
  const [slug, setSlug] = useState(page.slug);
  const [description, setDescription] = useState(page.description);
  const [published, setPublished] = useState(page.published);
  const save = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/status-pages/{id}", {
          params: { path: { org, id: page.id } },
          body: { title, slug, description, published, customDomain: page.customDomain ?? null },
        }),
      ),
    { success: "Saved", invalidates: [[...keys.org(org), "status-pages"]] },
  );
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base">Page</CardTitle>
      </CardHeader>
      <CardContent>
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="sp-title">Title</FieldLabel>
            <Input id="sp-title" value={title} onChange={(e) => setTitle(e.target.value)} />
          </Field>
          <Field>
            <FieldLabel htmlFor="sp-slug">Address</FieldLabel>
            <Input id="sp-slug" value={slug} onChange={(e) => setSlug(e.target.value)} />
            <FieldDescription>Served at /status/{slug}</FieldDescription>
          </Field>
          <Field>
            <FieldLabel htmlFor="sp-desc">Description</FieldLabel>
            <Textarea id="sp-desc" value={description} onChange={(e) => setDescription(e.target.value)} />
          </Field>
          <Field orientation="horizontal">
            <Switch id="sp-published" checked={published} onCheckedChange={setPublished} />
            <FieldLabel htmlFor="sp-published">Published</FieldLabel>
          </Field>
        </FieldGroup>
      </CardContent>
      <CardFooter className="justify-end">
        <Button onClick={() => save.mutate(undefined)} disabled={save.isPending}>
          Save
        </Button>
      </CardFooter>
    </Card>
  );
}

function Components({ org, page }: { org: string; page: Schemas["StatusPageDetail"] }) {
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const [components, setComponents] = useState(page.components);
  const [adding, setAdding] = useState("");
  const save = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/status-pages/{id}/components", {
          params: { path: { org, id: page.id } },
          body: components,
        }),
      ),
    { success: "Components saved", invalidates: [[...keys.org(org), "status-pages"]] },
  );
  const move = (index: number, by: number) => {
    const next = [...components];
    const [item] = next.splice(index, 1);
    if (item) next.splice(index + by, 0, item);
    setComponents(next);
  };
  const update = (index: number, patch: Partial<Schemas["Component"]>) =>
    setComponents(components.map((c, i) => (i === index ? { ...c, ...patch } : c)));
  const available = checks.filter((check) => !components.some((c) => c.checkId === check.id));
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base">Components</CardTitle>
        <CardDescription>Each shows a check's status under a name your users understand.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {components.map((component, index) => (
          <div key={component.checkId} className="flex items-center gap-2">
            <Input
              value={component.name}
              onChange={(e) => update(index, { name: e.target.value })}
              className="flex-1"
            />
            <Input
              placeholder="Group"
              value={component.groupName ?? ""}
              onChange={(e) => update(index, { groupName: e.target.value })}
              className="w-36"
            />
            <span className="w-40 truncate text-xs text-muted-foreground">
              {checks.find((c) => c.id === component.checkId)?.name}
            </span>
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={index === 0}
              onClick={() => move(index, -1)}
              aria-label="Up"
            >
              <ArrowUp />
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              disabled={index === components.length - 1}
              onClick={() => move(index, 1)}
              aria-label="Down"
            >
              <ArrowDown />
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              onClick={() => setComponents(components.filter((_, i) => i !== index))}
              aria-label="Remove"
            >
              <Trash2 />
            </Button>
          </div>
        ))}
        <div className="flex gap-2">
          <Select value={adding} onValueChange={setAdding}>
            <SelectTrigger className="flex-1">
              <SelectValue placeholder="Add a check" />
            </SelectTrigger>
            <SelectContent>
              {available.map((check) => (
                <SelectItem key={check.id} value={check.id}>
                  {check.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button
            variant="secondary"
            disabled={!adding}
            onClick={() => {
              const check = checks.find((c) => c.id === adding);
              if (check) setComponents([...components, { checkId: check.id, name: check.name, groupName: "" }]);
              setAdding("");
            }}
          >
            <Plus /> Add
          </Button>
        </div>
      </CardContent>
      <CardFooter className="justify-end">
        <Button onClick={() => save.mutate(undefined)} disabled={save.isPending}>
          Save components
        </Button>
      </CardFooter>
    </Card>
  );
}

function Notices({ org, page }: { org: string; page: string }) {
  const notices = useQuery(noticesQuery(org, page));
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [status, setStatus] = useState<string>("investigating");
  const [impact, setImpact] = useState<string>("minor");
  const invalidates = [[...keys.org(org), "status-pages", page, "notices"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/status-pages/{id}/notices", {
          params: { path: { org, id: page } },
          body: { title, body, status, impact },
        }),
      ),
    {
      success: "Notice posted",
      invalidates,
      onSuccess: () => {
        setTitle("");
        setBody("");
      },
    },
  );
  const update = useAction(
    (notice: Schemas["Notice"] & { status: string }) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/notices/{id}", {
          params: { path: { org, id: notice.id } },
          body: {
            title: notice.title,
            body: notice.body,
            status: notice.status,
            impact: notice.impact,
          },
        }),
      ),
    { invalidates },
  );
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base">Notices</CardTitle>
        <CardDescription>Tell your users what is happening, in your words.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <FieldGroup className="gap-3">
          <Input
            placeholder="Slow checkout for some customers"
            value={title}
            onChange={(e) => setTitle(e.target.value)}
          />
          <Textarea
            placeholder="What users see, and what you are doing about it"
            value={body}
            onChange={(e) => setBody(e.target.value)}
          />
          <div className="flex gap-2">
            <Select value={status} onValueChange={setStatus}>
              <SelectTrigger className="w-40 capitalize">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {NOTICE_STATUS.map((s) => (
                  <SelectItem key={s} value={s} className="capitalize">
                    {s}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Select value={impact} onValueChange={setImpact}>
              <SelectTrigger className="w-32 capitalize">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {IMPACT.map((s) => (
                  <SelectItem key={s} value={s} className="capitalize">
                    {s} impact
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <Button
              className="ml-auto"
              onClick={() => create.mutate(undefined)}
              disabled={!title.trim() || create.isPending}
            >
              Post
            </Button>
          </div>
        </FieldGroup>
        <ul className="flex flex-col divide-y">
          {(notices.data ?? []).map((notice) => (
            <li key={notice.id} className="flex flex-col gap-1 py-3">
              <div className="flex items-center gap-2">
                <span className="flex-1 font-medium">{notice.title}</span>
                <Select value={notice.status} onValueChange={(value) => update.mutate({ ...notice, status: value })}>
                  <SelectTrigger size="sm" className="w-36 capitalize">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {NOTICE_STATUS.map((s) => (
                      <SelectItem key={s} value={s} className="capitalize">
                        {s}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </div>
              <span className="text-xs text-muted-foreground">
                {notice.impact} impact · posted {ago(notice.createdAt)}
              </span>
              {notice.body && <p className="text-sm">{notice.body}</p>}
            </li>
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}

function StatusPageEditor() {
  const { org, pageId } = Route.useParams();
  const { data: page } = useSuspenseQuery(statusPageQuery(org, pageId));
  return (
    <Page className="max-w-5xl">
      <PageHeader
        title={page.title}
        description={<StatusBadge status={page.published ? "passing" : "paused"} />}
        actions={
          <Button variant="outline" asChild>
            <a href={`/status/${page.slug}`} target="_blank" rel="noreferrer">
              <ExternalLink /> View page
            </a>
          </Button>
        }
      />
      <div className="grid gap-6 lg:grid-cols-2">
        <div className="flex flex-col gap-6">
          <Settings org={org} page={page} />
          <Notices org={org} page={pageId} />
        </div>
        <Components org={org} page={page} />
      </div>
    </Page>
  );
}
