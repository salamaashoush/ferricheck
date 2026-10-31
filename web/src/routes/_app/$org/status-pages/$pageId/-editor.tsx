import { useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { useRef, useState } from "react";
import { ArrowDown, ArrowUp, ExternalLink, Megaphone, MoreHorizontal, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, noticesQuery, reachableChecksQuery, statusPageQuery } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { Panel } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { LeaveGuard } from "#/components/app/form-page";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";

const NOTICE_STATUS = ["investigating", "identified", "monitoring", "resolved", "scheduled"] as const;
const IMPACT = ["none", "minor", "major", "critical"] as const;

export function Settings({ org, page }: { org: string; page: Schemas["StatusPageDetail"] }) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const saved = useRef(false);
  const form = useAppForm({
    defaultValues: {
      title: page.title,
      slug: page.slug,
      description: page.description,
      customDomain: page.customDomain ?? "",
      published: page.published,
    },
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        saved.current = true;
        const next = await unwrap(
          api.PUT("/api/v1/orgs/{org}/status-pages/{id}", {
            params: { path: { org, id: page.id } },
            body: { ...value, customDomain: value.customDomain.trim() || null },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
        form.reset({ ...value, slug: next.slug, customDomain: next.customDomain ?? "" });
        toast.success("Saved");
      } catch (cause) {
        setError(placeError(form, cause));
      } finally {
        saved.current = false;
      }
    },
  });
  const dirty = useStore(form.store, (state) => state.isDirty);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  return (
    <>
      <SettingsCard
        title="Page"
        description="What your users see at the top, and where it lives."
        hint={dirty ? "Unsaved changes" : undefined}
        save={{
          dirty,
          pending: submitting,
          onSave: () => {
            clearServerErrors(form);
            return form.handleSubmit();
          },
        }}
      >
        {error && (
          <InlineAlert tone="bad" title="Not saved">
            {error}
          </InlineAlert>
        )}
        <FieldGroup className="max-w-[720px]">
          <form.AppField name="title">{(field) => <field.TextField label="Title" />}</form.AppField>
          <form.Subscribe selector={(state) => state.values.slug}>
            {(slug) => (
              <form.AppField name="slug">
                {(field) => <field.TextField label="Address" description={`Served at /status/${slug}`} />}
              </form.AppField>
            )}
          </form.Subscribe>
          <form.AppField name="description">{(field) => <field.TextareaField label="Description" />}</form.AppField>
          <form.Subscribe selector={(state) => state.values.customDomain.trim().toLowerCase()}>
            {(domain) => (
              <form.AppField name="customDomain">
                {(field) => (
                  <field.TextField
                    label="Custom domain"
                    placeholder="status.example.com"
                    autoComplete="off"
                    spellCheck={false}
                    description={
                      domain ? (
                        <>
                          Add a CNAME record for <code className="font-mono">{domain}</code> pointing at{" "}
                          <code className="font-mono">{page.dnsTarget}</code>. ferricheck does not issue a certificate
                          for it: serve HTTPS for the domain from your proxy or CDN, forwarding to{" "}
                          <code className="font-mono">/status/{page.slug}</code>.
                        </>
                      ) : (
                        "Optional. Your own hostname for this page, such as status.example.com."
                      )
                    }
                  />
                )}
              </form.AppField>
            )}
          </form.Subscribe>
          <form.AppField name="published">
            {(field) => (
              <field.SwitchField label="Published" description="Anyone with the address can see a published page." />
            )}
          </form.AppField>
        </FieldGroup>
      </SettingsCard>
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description="The changes to this page's settings are lost if you leave now."
      />
    </>
  );
}

/** The page's own actions beside its title: deleting it is not a setting, so it is not a card. */
export function StatusPageActions({ org, page }: { org: string; page: Schemas["StatusPageDetail"] }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [deleting, setDeleting] = useState(false);
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/status-pages/{id}", { params: { path: { org, id: page.id } } })),
    {
      success: `Deleted ${page.title}`,
      inline: true,
      // Leave first: refetching the deleted page while it is on screen would show not-found.
      onSuccess: async () => {
        await navigate({ to: "/$org/status-pages", params: { org } });
        queryClient.removeQueries({ queryKey: statusPageQuery(org, page.id).queryKey });
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
      },
    },
  );
  return (
    <>
      <Button variant="outline" asChild>
        <a href={`/status/${page.slug}`} target="_blank" rel="noreferrer">
          <ExternalLink /> View page
        </a>
      </Button>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" size="icon" aria-label="More actions">
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem variant="destructive" onSelect={() => setDeleting(true)}>
            <Trash2 /> Delete page…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={`Delete ${page.title}?`}
        description={`The page, its components and its notices are deleted, and ${page.published ? `/status/${page.slug} stops answering at once` : "its address never goes live"}. Checks and their history stay. This cannot be undone.`}
        action="Delete page"
        onConfirm={() => remove.mutateAsync(undefined)}
      />
    </>
  );
}

export function Components({ org, page }: { org: string; page: Schemas["StatusPageDetail"] }) {
  const { data: checks } = useSuspenseQuery(reachableChecksQuery(org));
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
    { success: "Components saved", invalidates: [[...keys.org(org), "status-pages"]], inline: true },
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
  // A tab switch unmounts the list, so unsaved edits ask before they are lost.
  const dirty = JSON.stringify(components) !== JSON.stringify(page.components);
  return (
    <>
      <LeaveGuard shouldBlock={() => dirty} description="The components have changes that have not been saved." />
      <PanelToolbar description="Each shows a check's status under a name your users understand.">
        <Button size="sm" onClick={() => save.mutate(undefined)} disabled={save.isPending}>
          {save.isPending && <Spinner />}
          Save components
        </Button>
      </PanelToolbar>
      <Panel className="flex flex-col gap-3 p-4">
        <ActionError action={save} title="Components not saved" />
        <div className="flex flex-col gap-2">
          {components.length === 0 && (
            <EmptyState
              variant="inline"
              className="px-0 py-1"
              title="No components yet."
              description="Add a check below."
            />
          )}
          {components.map((component, index) => (
            <div key={component.checkId} className="flex flex-wrap items-center gap-2 sm:flex-nowrap">
              <Input
                aria-label="Name"
                value={component.name}
                onChange={(e) => update(index, { name: e.target.value })}
                className="min-w-0 flex-1 basis-40"
              />
              <Input
                aria-label="Group"
                placeholder="Group"
                value={component.groupName ?? ""}
                onChange={(e) => update(index, { groupName: e.target.value })}
                className="w-32 min-w-0"
              />
              <span className="hidden w-32 truncate type-meta text-faint md:block">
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
          <div className="flex gap-2 pt-1">
            <Select value={adding} onValueChange={setAdding}>
              <SelectTrigger aria-label="Check to add" className="min-w-0 flex-1">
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
              variant="outline"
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
        </div>
      </Panel>
    </>
  );
}

function PostNoticeDialog({
  org,
  page,
  open,
  onOpenChange,
}: {
  org: string;
  page: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [title, setTitle] = useState("");
  const [body, setBody] = useState("");
  const [status, setStatus] = useState<string>("investigating");
  const [impact, setImpact] = useState<string>("minor");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/status-pages/{id}/notices", {
          params: { path: { org, id: page } },
          body: { title, body, status, impact },
        }),
      ),
    { success: "Notice posted", invalidates: [[...keys.org(org), "status-pages", page, "notices"]], inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setTitle("");
          setBody("");
        }
      }}
      title="Post a notice"
      description="It appears on the page at once, in your words."
      submitLabel="Post notice"
      errorTitle="Notice not posted"
      submitDisabled={!title.trim()}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="notice-title">Title</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="notice-title"
              placeholder="Slow checkout for some customers"
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <Field>
        <FieldLabel htmlFor="notice-body">Message</FieldLabel>
        <DialogField name="body">
          {(error) => (
            <Textarea
              id="notice-body"
              placeholder="What users see, and what you are doing about it"
              value={body}
              onChange={(e) => setBody(e.target.value)}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel>Status</FieldLabel>
          <Select value={status} onValueChange={setStatus}>
            <SelectTrigger aria-label="Notice status">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {NOTICE_STATUS.map((s) => (
                <SelectItem key={s} value={s}>
                  {statusLabel(s)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
        <Field>
          <FieldLabel>Impact</FieldLabel>
          <Select value={impact} onValueChange={setImpact}>
            <SelectTrigger aria-label="Impact">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {IMPACT.map((s) => (
                <SelectItem key={s} value={s}>
                  {statusLabel(s)} impact
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      </div>
    </FormDialog>
  );
}

export function Notices({ org, page }: { org: string; page: string }) {
  const notices = useQuery(noticesQuery(org, page));
  const [posting, setPosting] = useState(false);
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
    { invalidates: [[...keys.org(org), "status-pages", page, "notices"]] },
  );
  const list = notices.data ?? [];
  const post = (
    <Button size="sm" onClick={() => setPosting(true)}>
      <Plus /> Post notice
    </Button>
  );
  return (
    <>
      <PanelToolbar description="Tell your users what is happening, in your words.">
        {list.length > 0 && post}
      </PanelToolbar>
      <Panel>
        {list.length === 0 ? (
          <EmptyState
            icon={Megaphone}
            title="No notices yet"
            description="A notice tells your users on the public page what is happening and what you are doing about it."
            action={post}
          />
        ) : (
          <ul className="flex flex-col divide-y">
            {list.map((notice) => (
              <li key={notice.id} className="flex flex-col gap-1 px-4 py-3">
                <div className="flex items-center gap-2">
                  <StatusBadge status={notice.status} />
                  <span className="min-w-0 flex-1 truncate font-medium">{notice.title}</span>
                  <Select value={notice.status} onValueChange={(value) => update.mutate({ ...notice, status: value })}>
                    <SelectTrigger size="sm" aria-label={`Status of ${notice.title}`} className="w-36">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      {NOTICE_STATUS.map((s) => (
                        <SelectItem key={s} value={s}>
                          {statusLabel(s)}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </div>
                <span className="type-meta text-faint">
                  {statusLabel(notice.impact)} impact, posted <Timestamp iso={notice.createdAt} />
                </span>
                {notice.body && <p className="type-prose">{notice.body}</p>}
              </li>
            ))}
          </ul>
        )}
      </Panel>
      <PostNoticeDialog org={org} page={page} open={posting} onOpenChange={setPosting} />
    </>
  );
}
