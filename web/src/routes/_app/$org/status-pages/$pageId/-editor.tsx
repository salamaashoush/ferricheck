import { useNavigate } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useStore } from "@tanstack/react-form";
import { useRef, useState } from "react";
import { ExternalLink, MoreHorizontal, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, statusPageQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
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
import { FieldGroup } from "#/components/ui/field";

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
      customDomain: page.customDomain ?? "",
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
            body: { ...value, customDomain: value.customDomain.trim() },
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
      <SubscriptionsCard org={org} page={page} edit={edit} />
      <LeaveGuard
        shouldBlock={() => dirty && !saved.current}
        description="The changes to this page's settings are lost if you leave now."
      />
    </>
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
        toast.success("Saved");
      } catch (cause) {
        setError(placeError(form, cause));
      }
    },
  });
  const dirty = useStore(form.store, (state) => state.isDirty);
  const submitting = useStore(form.store, (state) => state.isSubmitting);
  return (
    <SettingsCard
      title="Subscriptions"
      description="How readers hear about reports without reloading the page."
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
