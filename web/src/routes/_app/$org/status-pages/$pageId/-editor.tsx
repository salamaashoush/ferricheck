import { useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { useRef, useState } from "react";
import { CircleCheck, ExternalLink, ImageUp, MoreHorizontal, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, statusPageQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { Errors } from "#/components/app/check-form/shared";
import { TimeZonePicker } from "#/components/app/maintenance-form";
import { Timestamp } from "#/components/app/time";
import { clearServerErrors, placeError, retireServerError, useAppForm } from "#/components/app/form";
import { SettingsCard } from "#/components/app/settings";
import { LeaveGuard } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";

export function Settings({ org, page }: { org: string; page: Schemas["StatusPageDetail"] }) {
  const edit = useRights(org).org("status_pages.edit");
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const saved = useRef(false);
  const form = useAppForm({
    defaultValues: {
      title: page.title,
      slug: page.slug,
      description: page.description,
      published: page.published,
    },
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        saved.current = true;
        const next = await unwrap(
          api.PATCH("/api/v1/orgs/{org}/status-pages/{id}", {
            params: { path: { org, id: page.id } },
            body: value,
          }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
        form.reset({ ...value, slug: next.slug });
        toast.success("Page saved");
      } catch (cause) {
        setError(placeError(form, cause));
      } finally {
        saved.current = false;
      }
    },
  });
  const dirty = useStore(form.store, (state) => state.isDirty);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  const values = useStore(form.store, (state) => state.values);
  return (
    <>
      <SettingsCard
        title="Page"
        description="What your users see at the top, and where it lives."
        collapsible
        summary={[values.title.trim() || "Untitled", values.published ? "Published" : "Draft"]}
        hint={!edit ? "Only owners and admins change a status page." : dirty ? "Unsaved changes" : undefined}
        readOnly={!edit}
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
          <form.AppField name="published">
            {(field) => (
              <field.SwitchField label="Published" description="Anyone with the address can see a published page." />
            )}
          </form.AppField>
        </FieldGroup>
      </SettingsCard>
      <AppearanceCard org={org} page={page} edit={edit} />
      <DomainCard org={org} page={page} edit={edit} />
      <SubscriptionsCard org={org} page={page} edit={edit} />
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description="The changes to this page's settings are lost if you leave now."
      />
    </>
  );
}

/** WCAG's contrast of white text on `hex`, or undefined for anything but #rrggbb. */
function contrastWithWhite(hex: string): number | undefined {
  const match = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex.trim());
  const [, rr, gg, bb] = match ?? [];
  if (!rr || !gg || !bb) return undefined;
  const toLinear = (part: string) => {
    const c = Number.parseInt(part, 16) / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  const r = toLinear(rr);
  const g = toLinear(gg);
  const b = toLinear(bb);
  return 1.05 / (0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05);
}

/** The page's logo, button colour and the clock its days and times follow. */
function AppearanceCard({ org, page, edit }: { org: string; page: Schemas["StatusPageDetail"]; edit: boolean }) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const picker = useRef<HTMLInputElement>(null);
  const refresh = () => queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
  const form = useAppForm({
    defaultValues: { accent: page.accent ?? "", timezone: page.timezone },
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const next = await unwrap(
          api.PATCH("/api/v1/orgs/{org}/status-pages/{id}", {
            params: { path: { org, id: page.id } },
            body: { accent: value.accent.trim(), timezone: value.timezone },
          }),
        );
        await refresh();
        form.reset({ accent: next.accent ?? "", timezone: next.timezone });
        toast.success("Appearance saved");
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  const upload = useAction(
    // The API takes the file's bytes as they are; openapi-fetch would
    // send them as JSON unless told otherwise.
    async (file: File) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/status-pages/{id}/logo", {
          params: { path: { org, id: page.id } },
          body: Array.from(new Uint8Array(await file.arrayBuffer())),
          bodySerializer: (bytes) => new Uint8Array(bytes),
          headers: { "content-type": "application/octet-stream" },
        }),
      ),
    { success: "Logo uploaded", invalidates: [[...keys.org(org), "status-pages"]], inline: true },
  );
  const removeLogo = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/status-pages/{id}/logo", { params: { path: { org, id: page.id } } })),
    { success: "Logo removed", invalidates: [[...keys.org(org), "status-pages"]] },
  );
  const dirty = useStore(form.store, (state) => state.isDirty);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  const values = useStore(form.store, (state) => state.values);
  return (
    <SettingsCard
      title="Appearance"
      description="What makes the page recognisably yours, and the clock its days and times follow."
      collapsible
      summary={[page.logoUrl ? "Custom logo" : "Default logo", values.accent.trim() || false, values.timezone]}
      hint={dirty ? "Unsaved changes" : undefined}
      readOnly={!edit}
      error={upload.error}
      errorTitle="Logo not uploaded"
      save={{ dirty, pending: submitting, onSave: () => form.handleSubmit() }}
    >
      {error && (
        <InlineAlert tone="bad" title="Not saved">
          {error}
        </InlineAlert>
      )}
      <FieldGroup className="max-w-[720px]">
        <Field>
          <FieldLabel>Logo</FieldLabel>
          <div className="flex flex-wrap items-center gap-3">
            <div className="flex h-12 w-40 items-center justify-center rounded-md border bg-background px-3">
              {page.logoUrl ? (
                <img
                  src={`${page.logoUrl}&preview=true`}
                  alt="The page's logo"
                  className="max-h-8 max-w-full object-contain"
                />
              ) : (
                <span className="type-meta text-faint">No logo</span>
              )}
            </div>
            <input
              ref={picker}
              type="file"
              accept="image/png,image/jpeg,image/webp,image/svg+xml"
              className="sr-only"
              tabIndex={-1}
              aria-label="Logo to upload"
              onChange={(event) => {
                const file = event.target.files?.[0];
                if (file) upload.mutate(file);
                event.target.value = "";
              }}
            />
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => picker.current?.click()}
              disabled={upload.isPending}
            >
              <ImageUp /> {page.logoUrl ? "Replace logo" : "Upload logo"}
            </Button>
            {page.logoUrl && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => removeLogo.mutate(undefined)}
                disabled={removeLogo.isPending}
              >
                Remove
              </Button>
            )}
          </div>
          <FieldDescription>
            PNG, JPEG, WebP or SVG, up to 512 KiB, shown 32 pixels tall above the title.
          </FieldDescription>
        </Field>
        <form.Subscribe selector={(state) => state.values.accent}>
          {(accent) => {
            const contrast = contrastWithWhite(accent);
            return (
              <div className="flex items-start gap-3">
                <div
                  aria-hidden
                  className="mt-7 size-9 shrink-0 rounded-md border"
                  style={{ background: contrast ? accent : "var(--primary)" }}
                />
                <form.AppField name="accent">
                  {(field) => (
                    <field.TextField
                      label="Accent colour"
                      placeholder="#1d4ed8"
                      autoComplete="off"
                      spellCheck={false}
                      description={
                        contrast === undefined
                          ? "Optional. The colour of the page's buttons, as #rrggbb."
                          : contrast < 4.5
                            ? `White text on it has a contrast of ${contrast.toFixed(1)}:1; it needs 4.5:1, so pick a darker colour.`
                            : `White text on it has a contrast of ${contrast.toFixed(1)}:1.`
                      }
                    />
                  )}
                </form.AppField>
              </div>
            );
          }}
        </form.Subscribe>
        <form.Field name="timezone">
          {(field) => (
            <Field data-invalid={field.state.meta.errors.length > 0 || undefined}>
              <FieldLabel>Time zone</FieldLabel>
              <TimeZonePicker
                value={field.state.value}
                onChange={field.handleChange}
                invalid={field.state.meta.errors.length > 0}
              />
              {field.state.meta.errors.length > 0 ? (
                <Errors meta={field.state.meta} />
              ) : (
                <FieldDescription>
                  Days on the uptime bars and every time on the page follow this clock.
                </FieldDescription>
              )}
            </Field>
          )}
        </form.Field>
      </FieldGroup>
    </SettingsCard>
  );
}

/** Serving the page at a domain of the organization's, once its DNS is verified to point here. */
function DomainCard({ org, page, edit }: { org: string; page: Schemas["StatusPageDetail"]; edit: boolean }) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: { customDomain: page.customDomain ?? "" },
    listeners: { onChange: retireServerError },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        const next = await unwrap(
          api.PATCH("/api/v1/orgs/{org}/status-pages/{id}", {
            params: { path: { org, id: page.id } },
            body: { customDomain: value.customDomain.trim() },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
        form.reset({ customDomain: next.customDomain ?? "" });
        toast.success(next.customDomain ? "Domain saved; verify it once its DNS record is in place" : "Domain removed");
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  const verify = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/status-pages/{id}/domain/verify", { params: { path: { org, id: page.id } } }),
      ),
    {
      success: (next) => `Verified; the page answers at ${next.customDomain}`,
      invalidates: [[...keys.org(org), "status-pages"]],
      inline: true,
    },
  );
  const dirty = useStore(form.store, (state) => state.isDirty);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  const customDomain = useStore(form.store, (state) => state.values.customDomain);
  const domain = page.customDomain;
  return (
    <SettingsCard
      title="Custom domain"
      description="Serve the page at a hostname of yours, such as status.example.com, instead of under /status here."
      collapsible
      summary={[
        customDomain.trim() || "Not configured",
        Boolean(customDomain.trim()) && !dirty && (page.domainVerifiedAt ? "Verified" : "Unverified"),
      ]}
      hint={dirty ? "Unsaved changes" : undefined}
      readOnly={!edit}
      error={verify.error}
      errorTitle="Not verified"
      actions={
        domain && !dirty && edit ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={() => verify.mutate(undefined)}
            disabled={verify.isPending}
          >
            {page.domainVerifiedAt ? "Verify again" : "Verify"}
          </Button>
        ) : undefined
      }
      save={{ dirty, pending: submitting, onSave: () => form.handleSubmit() }}
    >
      {error && (
        <InlineAlert tone="bad" title="Not saved">
          {error}
        </InlineAlert>
      )}
      <FieldGroup className="max-w-[720px]">
        <form.AppField name="customDomain">
          {(field) => (
            <field.TextField label="Domain" placeholder="status.example.com" autoComplete="off" spellCheck={false} />
          )}
        </form.AppField>
      </FieldGroup>
      {domain &&
        (page.domainVerifiedAt ? (
          <p className="flex items-center gap-2 text-ok-foreground">
            <CircleCheck className="size-4" aria-hidden />
            <span>
              Verified <Timestamp iso={page.domainVerifiedAt} />. The page answers at{" "}
              <a href={page.url} className="font-medium text-link hover:underline">
                {domain}
              </a>
              .
            </span>
          </p>
        ) : (
          <div className="flex max-w-[72ch] flex-col gap-2 type-prose">
            <p>Add this record at your DNS host, then verify. Until then the domain answers nothing.</p>
            <dl className="grid grid-cols-[max-content_1fr] gap-x-6 gap-y-1 rounded-md border bg-sunken px-4 py-3 font-mono type-meta">
              <dt className="text-muted-foreground">Type</dt>
              <dd>CNAME</dd>
              <dt className="text-muted-foreground">Name</dt>
              <dd className="break-all">{domain}</dd>
              <dt className="text-muted-foreground">Target</dt>
              <dd className="break-all">{page.dnsTarget}</dd>
            </dl>
          </div>
        ))}
      {domain && (
        <p className="max-w-[72ch] type-meta text-muted-foreground">
          The certificate comes from the proxy in front of ferricheck. With Caddy's on-demand TLS, point its{" "}
          <code className="font-mono">ask</code> at <code className="font-mono">/api/v1/public/domains/check</code> so
          it issues one only for verified domains.
        </p>
      )}
    </SettingsCard>
  );
}

/** What readers may subscribe with: email, webhooks, feeds. */
function SubscriptionsCard({ org, page, edit }: { org: string; page: Schemas["StatusPageDetail"]; edit: boolean }) {
  const queryClient = useQueryClient();
  const [error, setError] = useState<string>();
  const form = useAppForm({
    defaultValues: {
      emailSubscriptions: page.subscriptions.email,
      webhookSubscriptions: page.subscriptions.webhook,
      feeds: page.subscriptions.feeds,
    },
    onSubmit: async ({ value }) => {
      setError(undefined);
      try {
        await unwrap(
          api.PATCH("/api/v1/orgs/{org}/status-pages/{id}", { params: { path: { org, id: page.id } }, body: value }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
        form.reset(value);
        toast.success("Subscriptions saved");
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  const dirty = useStore(form.store, (state) => state.isDirty);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  const values = useStore(form.store, (state) => state.values);
  const enabledChannels = [
    values.emailSubscriptions && "Email",
    values.webhookSubscriptions && "Webhooks",
    values.feeds && "Feeds",
  ].filter((channel): channel is string => Boolean(channel));
  return (
    <SettingsCard
      title="Subscriptions"
      description="How readers hear about reports without reloading the page."
      collapsible
      summary={enabledChannels.length > 0 ? enabledChannels : ["None enabled"]}
      hint={dirty ? "Unsaved changes" : undefined}
      readOnly={!edit}
      save={{ dirty, pending: submitting, onSave: () => form.handleSubmit() }}
    >
      {error && (
        <InlineAlert tone="bad" title="Not saved">
          {error}
        </InlineAlert>
      )}
      <FieldGroup className="max-w-[720px]">
        <form.AppField name="emailSubscriptions">
          {(field) => (
            <field.SwitchField
              label="Email"
              description="Readers confirm by a link, choose components, and unsubscribe in one click."
            />
          )}
        </form.AppField>
        <form.AppField name="webhookSubscriptions">
          {(field) => (
            <field.SwitchField
              label="Webhooks"
              description="Signed JSON to a URL the reader gives, once it answers a test delivery."
            />
          )}
        </form.AppField>
        <form.AppField name="feeds">
          {(field) => <field.SwitchField label="Atom and RSS feeds" description="No subscription to manage." />}
        </form.AppField>
      </FieldGroup>
    </SettingsCard>
  );
}

/** The page's own actions beside its title: deleting it is not a setting, so it is not a card. */
export function StatusPageActions({ org, page }: { org: string; page: Schemas["StatusPageDetail"] }) {
  const edit = useRights(org).org("status_pages.edit");
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [deleting, setDeleting] = useState(false);
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/status-pages/{id}", { params: { path: { org, id: page.id } } })),
    {
      success: `${page.title} deleted`,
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
        <a
          href={page.published ? `/status/${page.slug}` : `/status/${page.slug}?preview=true`}
          target="_blank"
          rel="noreferrer"
        >
          <ExternalLink /> {page.published ? "View page" : "Preview"}
        </a>
      </Button>
      {edit && (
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
      )}
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={`Delete ${page.title}?`}
        description={`The page, its components and its reports are deleted, and ${page.published ? `/status/${page.slug} stops answering at once` : "its address never goes live"}. Checks and their history stay. This cannot be undone.`}
        action="Delete page"
        onConfirm={() => remove.mutateAsync(undefined)}
      />
    </>
  );
}
