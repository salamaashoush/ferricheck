import { keepPreviousData, useQuery } from "@tanstack/react-query";
import {
  ChevronDown,
  ChevronRight,
  CircleAlert,
  ExternalLink,
  Flag,
  GitCommitHorizontal,
  KeyRound,
  Plus,
  Rocket,
  SlidersHorizontal,
  Tag,
  Trash2,
  Webhook,
} from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { cn } from "cn";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { changeEventsQuery, keys } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter, FilterBar } from "#/components/app/filter-bar";
import type { Facet } from "#/components/app/filter-bar";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader, Panel } from "#/components/app/page";
import { Timestamp } from "#/components/app/time";
import { SearchField } from "#/components/app/toolbar";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { safeExternalHref } from "#/lib/slo";

type ChangeEvent = Schemas["ChangeEvent"];
type ChangeEventKind = Schemas["ChangeEventKind"];

type WebhookProvider = "github" | "gitlab" | "vercel" | "argocd" | "launchdarkly" | "generic";

type ChangeEventSource = {
  id: string;
  projectId: string;
  name: string;
  provider: WebhookProvider;
  environment?: string | null;
  enabled: boolean;
  webhookUrl: string;
  createdAt: string;
  lastReceivedAt?: string | null;
};

type CreatedChangeEventSource = ChangeEventSource & {
  signingSecret: string;
};

const WEBHOOK_PROVIDERS: { value: WebhookProvider; label: string; hint: string }[] = [
  { value: "github", label: "GitHub", hint: "Signed with X-Hub-Signature-256 (deployment_status, release)." },
  { value: "gitlab", label: "GitLab", hint: "Authenticated via X-Gitlab-Token (deployment, release)." },
  { value: "vercel", label: "Vercel", hint: "Signed with x-vercel-signature (deployment.succeeded/created)." },
  { value: "argocd", label: "ArgoCD", hint: "HMAC-SHA256 signed notifications webhook for app sync events." },
  { value: "launchdarkly", label: "LaunchDarkly", hint: "Signed with X-LD-Signature for feature flag changes." },
  { value: "generic", label: "Generic", hint: "Signed with X-Ferricheck-Signature HMAC-SHA256 JSON payload." },
];

const PROVIDER_LABEL: Record<WebhookProvider, string> = {
  github: "GitHub",
  gitlab: "GitLab",
  vercel: "Vercel",
  argocd: "ArgoCD",
  launchdarkly: "LaunchDarkly",
  generic: "Generic",
};

const KIND_META: Record<ChangeEventKind, { label: string; icon: LucideIcon; className: string }> = {
  deploy: {
    label: "Deploy",
    icon: Rocket,
    className: "border-info/30 bg-info-subtle text-info-foreground",
  },
  config: {
    label: "Config",
    icon: SlidersHorizontal,
    className: "border-warn/30 bg-warn-subtle text-warn-foreground",
  },
  feature_flag: {
    label: "Feature flag",
    icon: Flag,
    className: "border-ok/30 bg-ok-subtle text-ok-foreground",
  },
  incident: {
    label: "Incident",
    icon: CircleAlert,
    className: "border-bad/30 bg-bad-subtle text-bad-foreground",
  },
  other: {
    label: "Other",
    icon: Tag,
    className: "border-border bg-sunken text-muted-foreground",
  },
};

const KIND_ORDER: ChangeEventKind[] = ["deploy", "config", "feature_flag", "incident", "other"];

const KIND_FACETS: Facet<ChangeEventKind>[] = KIND_ORDER.map((value) => {
  const Icon = KIND_META[value].icon;
  return {
    value,
    label: KIND_META[value].label,
    icon: <Icon className="size-3.5 text-muted-foreground" aria-hidden />,
  };
});

function KindBadge({ kind }: { kind: ChangeEventKind }) {
  const meta = KIND_META[kind];
  const Icon = meta.icon;
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 type-meta font-medium whitespace-nowrap",
        meta.className,
      )}
    >
      <Icon className="size-3 shrink-0" aria-hidden />
      {meta.label}
    </span>
  );
}

function RecordChangeEventDialog({
  org,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [kind, setKind] = useState<ChangeEventKind>("deploy");
  const [title, setTitle] = useState("");
  const [version, setVersion] = useState("");
  const [environment, setEnvironment] = useState("");
  const [commitSha, setCommitSha] = useState("");
  const [url, setUrl] = useState("");
  const [validationError, setValidationError] = useState<string>();

  const record = useAction(
    (body: Schemas["CreateChangeEventInput"]) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/change-events", {
          params: { path: { org, project } },
          body,
        }),
      ),
    {
      success: "Change event recorded",
      invalidates: [[...keys.org(org), "projects", project, "change-events"]],
      inline: true,
    },
  );

  const resetForm = () => {
    setKind("deploy");
    setTitle("");
    setVersion("");
    setEnvironment("");
    setCommitSha("");
    setUrl("");
    setValidationError(undefined);
  };

  const handleOpenChange = (next: boolean) => {
    if (!next) resetForm();
    onOpenChange(next);
  };

  const submit = async () => {
    setValidationError(undefined);
    const trimmedTitle = title.trim();
    if (!trimmedTitle) {
      setValidationError("Enter a title describing this change.");
      throw new Error("Title is required.");
    }
    const trimmedUrl = url.trim();
    if (trimmedUrl && !safeExternalHref(trimmedUrl)) {
      setValidationError("URL must start with http:// or https://.");
      throw new Error("Invalid URL.");
    }

    await record.mutateAsync({
      kind,
      title: trimmedTitle,
      version: version.trim() || null,
      environment: environment.trim() || null,
      commitSha: commitSha.trim() || null,
      url: trimmedUrl || null,
      source: "ui",
    });
  };

  return (
    <FormDialog
      open={open}
      onOpenChange={handleOpenChange}
      title="Record change event"
      description="Log a deployment, configuration change, feature-flag toggle, or incident marker to correlate with check failures and SLO burn."
      submitLabel="Record event"
      errorTitle="Change event not recorded"
      onSubmit={submit}
    >
      {validationError && <FieldError>{validationError}</FieldError>}

      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel htmlFor="change-event-kind">Kind</FieldLabel>
          <Select value={kind} onValueChange={(next) => setKind(next as ChangeEventKind)}>
            <SelectTrigger id="change-event-kind">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {KIND_ORDER.map((value) => (
                <SelectItem key={value} value={value}>
                  {KIND_META[value].label}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>

        <Field>
          <FieldLabel htmlFor="change-event-environment">Environment</FieldLabel>
          <DialogField name="environment">
            {(error) => (
              <Input
                id="change-event-environment"
                placeholder="production"
                value={environment}
                aria-invalid={Boolean(error)}
                onChange={(event) => setEnvironment(event.target.value)}
              />
            )}
          </DialogField>
        </Field>
      </div>

      <Field>
        <FieldLabel htmlFor="change-event-title">Title</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="change-event-title"
              placeholder="Deploy checkout-api v2.14.0"
              value={title}
              aria-invalid={Boolean(error)}
              onChange={(event) => setTitle(event.target.value)}
            />
          )}
        </DialogField>
      </Field>

      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel htmlFor="change-event-version">Version</FieldLabel>
          <DialogField name="version">
            {(error) => (
              <Input
                id="change-event-version"
                placeholder="v2.14.0"
                className="font-mono text-xs"
                value={version}
                aria-invalid={Boolean(error)}
                onChange={(event) => setVersion(event.target.value)}
              />
            )}
          </DialogField>
        </Field>

        <Field>
          <FieldLabel htmlFor="change-event-commit">Commit SHA</FieldLabel>
          <DialogField name="commitSha">
            {(error) => (
              <Input
                id="change-event-commit"
                placeholder="a1b2c3d4"
                className="font-mono text-xs"
                value={commitSha}
                aria-invalid={Boolean(error)}
                onChange={(event) => setCommitSha(event.target.value)}
              />
            )}
          </DialogField>
        </Field>
      </div>

      <Field>
        <FieldLabel htmlFor="change-event-url">Link</FieldLabel>
        <DialogField name="url">
          {(error) => (
            <Input
              id="change-event-url"
              type="url"
              placeholder="https://github.com/acme/web/releases/tag/v2.14.0"
              className="font-mono text-xs"
              value={url}
              aria-invalid={Boolean(error)}
              onChange={(event) => setUrl(event.target.value)}
            />
          )}
        </DialogField>
        <FieldDescription>Optional link to a release, pull request, or change ticket.</FieldDescription>
      </Field>
    </FormDialog>
  );
}

function CreateWebhookSourceDialog({
  org,
  project,
  open,
  onOpenChange,
  onCreated,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated: (created: CreatedChangeEventSource) => void;
}) {
  const [provider, setProvider] = useState<WebhookProvider>("github");
  const [name, setName] = useState("");
  const [environment, setEnvironment] = useState("");

  const sourcesKey = [...keys.org(org), "projects", project, "change-event-sources"];

  const create = useAction(
    async (body: { name: string; provider: WebhookProvider; environment: string | null }) => {
      const response = await fetch(
        `/api/v1/orgs/${encodeURIComponent(org)}/projects/${encodeURIComponent(project)}/change-events/sources`,
        {
          method: "POST",
          credentials: "same-origin",
          headers: { "content-type": "application/json" },
          body: JSON.stringify(body),
        },
      );
      if (!response.ok) {
        const err = (await response.json().catch(() => undefined)) as { error?: { message?: string } } | undefined;
        throw new Error(err?.error?.message ?? `Failed to create webhook source (${response.status})`);
      }
      return (await response.json()) as CreatedChangeEventSource;
    },
    {
      success: "Inbound webhook source created",
      invalidates: [sourcesKey],
      inline: true,
    },
  );

  const reset = () => {
    setProvider("github");
    setName("");
    setEnvironment("");
  };

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      reset();
      create.reset();
    }
    onOpenChange(next);
  };

  const selectedProvider = WEBHOOK_PROVIDERS.find((item) => item.value === provider);

  const submit = async () => {
    const trimmed = name.trim();
    if (!trimmed) {
      throw new Error("Enter a name for this webhook source.");
    }
    const created = await create.mutateAsync({
      name: trimmed,
      provider,
      environment: environment.trim() || null,
    });
    create.reset();
    onCreated(created);
  };

  return (
    <FormDialog
      open={open}
      onOpenChange={handleOpenChange}
      title="Add inbound webhook source"
      description="Receive signed deployment, release, and feature-flag webhooks automatically into your change timeline."
      submitLabel="Create source"
      errorTitle="Webhook source not created"
      onSubmit={submit}
    >
      <Field>
        <FieldLabel htmlFor="webhook-source-provider">Provider</FieldLabel>
        <Select value={provider} onValueChange={(next) => setProvider(next as WebhookProvider)}>
          <SelectTrigger id="webhook-source-provider">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {WEBHOOK_PROVIDERS.map((item) => (
              <SelectItem key={item.value} value={item.value}>
                {item.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {selectedProvider && <FieldDescription>{selectedProvider.hint}</FieldDescription>}
      </Field>

      <Field>
        <FieldLabel htmlFor="webhook-source-name">Name</FieldLabel>
        <Input
          id="webhook-source-name"
          placeholder="GitHub Production Releases"
          value={name}
          onChange={(event) => setName(event.target.value)}
        />
      </Field>

      <Field>
        <FieldLabel htmlFor="webhook-source-env">Default environment</FieldLabel>
        <Input
          id="webhook-source-env"
          placeholder="production"
          value={environment}
          onChange={(event) => setEnvironment(event.target.value)}
        />
        <FieldDescription>
          Optional fallback when the incoming webhook does not specify an environment.
        </FieldDescription>
      </Field>
    </FormDialog>
  );
}

function CreatedWebhookSecretDialog({
  source,
  onClose,
}: {
  source: CreatedChangeEventSource | null;
  onClose: () => void;
}) {
  const providerLabel = source ? (PROVIDER_LABEL[source.provider] ?? source.provider) : "";
  return (
    <Dialog open={Boolean(source)} onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        showCloseButton={false}
        onInteractOutside={(event) => event.preventDefault()}
        onEscapeKeyDown={(event) => event.preventDefault()}
        className="sm:max-w-lg"
      >
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <KeyRound className="size-4 text-muted-foreground" aria-hidden="true" />
            Copy webhook URL and signing secret
          </DialogTitle>
          <DialogDescription>
            Save the signing secret now—it is shown only once and cannot be retrieved again.
          </DialogDescription>
        </DialogHeader>
        {source && (
          <div className="flex flex-col gap-4">
            <InlineAlert tone="warn" title={`${providerLabel} · ${source.name}`}>
              Configure this URL and secret in your {providerLabel} webhook settings.
            </InlineAlert>
            <div className="flex flex-col gap-1.5">
              <span className="type-label text-muted-foreground">Webhook URL</span>
              <div className="flex items-start gap-1.5 rounded-md border bg-sunken px-2.5 py-1.5">
                <code className="min-w-0 flex-1 font-mono text-xs break-all text-foreground select-all">
                  {source.webhookUrl}
                </code>
                <CopyButton value={source.webhookUrl} label="Copy webhook URL" />
              </div>
            </div>
            <div className="flex flex-col gap-1.5">
              <span className="type-label text-muted-foreground">Signing secret (shown once)</span>
              <div className="flex items-start gap-1.5 rounded-md border bg-sunken px-2.5 py-1.5">
                <code className="min-w-0 flex-1 font-mono text-xs break-all text-foreground select-all">
                  {source.signingSecret}
                </code>
                <CopyButton value={source.signingSecret} label="Copy signing secret" />
              </div>
            </div>
          </div>
        )}
        <DialogFooter>
          <Button onClick={onClose}>Done, I saved the secret</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function InboundWebhookSources({ org, project, mayEdit }: { org: string; project: string; mayEdit: boolean }) {
  const [open, setOpen] = useState(false);
  const [createOpen, setCreateOpen] = useState(false);
  const [justCreated, setJustCreated] = useState<CreatedChangeEventSource | null>(null);

  const sourcesKey = [...keys.org(org), "projects", project, "change-event-sources"];

  const sourcesQuery = useQuery({
    queryKey: sourcesKey,
    queryFn: async (): Promise<ChangeEventSource[]> => {
      const response = await fetch(
        `/api/v1/orgs/${encodeURIComponent(org)}/projects/${encodeURIComponent(project)}/change-events/sources`,
        { credentials: "same-origin" },
      );
      if (!response.ok) {
        const body = (await response.json().catch(() => undefined)) as { error?: { message?: string } } | undefined;
        throw new Error(body?.error?.message ?? `Failed to load inbound webhook sources (${response.status})`);
      }
      const payload = (await response.json()) as { items?: ChangeEventSource[] };
      return Array.isArray(payload.items) ? payload.items : [];
    },
  });

  const removeSource = useAction(
    async (source: ChangeEventSource) => {
      const response = await fetch(
        `/api/v1/orgs/${encodeURIComponent(org)}/projects/${encodeURIComponent(project)}/change-events/sources/${encodeURIComponent(source.id)}`,
        { method: "DELETE", credentials: "same-origin" },
      );
      if (!response.ok && response.status !== 204) {
        const err = (await response.json().catch(() => undefined)) as { error?: { message?: string } } | undefined;
        throw new Error(err?.error?.message ?? `Failed to delete webhook source (${response.status})`);
      }
    },
    {
      success: "Webhook source deleted",
      invalidates: [sourcesKey],
      inline: true,
    },
  );

  const sources = sourcesQuery.data ?? [];

  return (
    <Collapsible open={open} onOpenChange={setOpen} className="mb-5">
      <Panel>
        <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
          <CollapsibleTrigger asChild>
            <button
              type="button"
              className="flex min-w-0 flex-1 items-center gap-2 rounded-sm text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
            >
              {open ? (
                <ChevronDown className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
              ) : (
                <ChevronRight className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
              )}
              <Webhook className="size-4 shrink-0 text-muted-foreground" aria-hidden="true" />
              <span className="type-heading">Inbound webhook sources</span>
              {!sourcesQuery.isPending && !sourcesQuery.isError && (
                <Badge variant="outline" className="font-mono text-xs tabular-nums">
                  {sources.length}
                </Badge>
              )}
            </button>
          </CollapsibleTrigger>
          {mayEdit && (
            <Button
              size="sm"
              variant="outline"
              onClick={() => {
                setOpen(true);
                setCreateOpen(true);
              }}
            >
              <Plus aria-hidden="true" />
              Add source
            </Button>
          )}
        </div>
        <CollapsibleContent>
          <div className="border-t px-4 py-3">
            {sourcesQuery.isPending ? (
              <p className="type-meta text-muted-foreground">Loading inbound webhook sources…</p>
            ) : sourcesQuery.isError ? (
              <InlineAlert
                tone="bad"
                title="Couldn't load inbound webhook sources"
                action={
                  <Button size="sm" variant="outline" onClick={() => void sourcesQuery.refetch()}>
                    Retry
                  </Button>
                }
              >
                {errorMessage(sourcesQuery.error)}
              </InlineAlert>
            ) : sources.length === 0 ? (
              <p className="type-meta text-muted-foreground">
                No inbound webhook sources configured yet. Connect GitHub, GitLab, Vercel, ArgoCD, LaunchDarkly, or a
                generic signed webhook to record deployments and flag changes automatically.
              </p>
            ) : (
              <div className="divide-y">
                {sources.map((source) => (
                  <div
                    key={source.id}
                    className="flex flex-wrap items-center justify-between gap-3 py-2.5 first:pt-0 last:pb-0"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <Badge variant="secondary" className="text-xs font-medium">
                          {PROVIDER_LABEL[source.provider] ?? source.provider}
                        </Badge>
                        <span className="truncate font-medium text-foreground">{source.name}</span>
                        {source.environment && (
                          <Badge variant="outline" className="font-normal text-muted-foreground">
                            {source.environment}
                          </Badge>
                        )}
                      </div>
                      <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 type-meta text-muted-foreground">
                        <span className="inline-flex max-w-full min-w-0 items-center gap-1">
                          <code className="max-w-md truncate font-mono text-xs">{source.webhookUrl}</code>
                          <CopyButton value={source.webhookUrl} label={`Copy ${source.name} webhook URL`} />
                        </span>
                        <span>
                          Last received: {source.lastReceivedAt ? <Timestamp iso={source.lastReceivedAt} /> : "Never"}
                        </span>
                      </div>
                    </div>
                    {mayEdit && (
                      <ConfirmDialog
                        title={`Delete "${source.name}"?`}
                        description="Future inbound webhooks sent to this URL will be rejected immediately."
                        action="Delete source"
                        onConfirm={() => removeSource.mutateAsync(source)}
                      >
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          aria-label={`Delete ${source.name}`}
                          className="text-muted-foreground hover:text-destructive-foreground"
                        >
                          <Trash2 />
                        </Button>
                      </ConfirmDialog>
                    )}
                  </div>
                ))}
              </div>
            )}
          </div>
        </CollapsibleContent>
      </Panel>

      {mayEdit && (
        <CreateWebhookSourceDialog
          org={org}
          project={project}
          open={createOpen}
          onOpenChange={setCreateOpen}
          onCreated={(created) => setJustCreated(created)}
        />
      )}
      <CreatedWebhookSecretDialog source={justCreated} onClose={() => setJustCreated(null)} />
    </Collapsible>
  );
}

export function ChangeEventsPage({ org, project }: { org: string; project: string }) {
  const can = useRights(org);
  const mayEdit = can.project(project, "checks.edit");

  const [kindFilter, setKindFilter] = useState<ChangeEventKind[]>([]);
  const [environmentInput, setEnvironmentInput] = useState("");
  const [debouncedEnvironment, setDebouncedEnvironment] = useState("");
  const [recordOpen, setRecordOpen] = useCreateDialog();

  useEffect(() => {
    const timer = setTimeout(() => setDebouncedEnvironment(environmentInput.trim()), 200);
    return () => clearTimeout(timer);
  }, [environmentInput]);

  const activeKind = kindFilter[0];
  const events = useQuery({
    ...changeEventsQuery(org, project, {
      kind: activeKind,
      environment: debouncedEnvironment || undefined,
    }),
    placeholderData: keepPreviousData,
  });

  const remove = useAction(
    (event: ChangeEvent) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/change-events/{event}", {
          params: { path: { org, project, event: event.id } },
        }),
      ),
    {
      success: "Change event deleted",
      invalidates: [[...keys.org(org), "projects", project, "change-events"]],
      inline: true,
    },
  );

  const activeFilters = (activeKind ? 1 : 0) + (environmentInput.trim() ? 1 : 0);

  const columns: Column<ChangeEvent>[] = [
    {
      id: "kind",
      header: "Kind",
      width: "w-32",
      cell: (event) => <KindBadge kind={event.kind} />,
    },
    {
      id: "title",
      header: "Event",
      grow: true,
      cell: (event) => (
        <div className="min-w-0">
          <Truncate className="font-medium text-foreground">{event.title}</Truncate>
          {event.source && event.source !== "api" && <span className="type-meta text-faint">via {event.source}</span>}
        </div>
      ),
    },
    {
      id: "environment",
      header: "Environment",
      width: "w-32",
      hideBelow: "sm",
      cell: (event) =>
        event.environment ? (
          <Badge variant="outline" className="font-normal text-muted-foreground">
            {event.environment}
          </Badge>
        ) : (
          <span className="text-faint">—</span>
        ),
    },
    {
      id: "version",
      header: "Version",
      width: "w-28",
      hideBelow: "md",
      cell: (event) =>
        event.version ? (
          <Truncate className="font-mono type-meta text-foreground">{event.version}</Truncate>
        ) : (
          <span className="text-faint">—</span>
        ),
    },
    {
      id: "commit",
      header: "Commit",
      width: "w-32",
      hideBelow: "lg",
      cell: (event) =>
        event.commitSha ? (
          <div className="inline-flex items-center gap-0.5">
            <Tooltip>
              <TooltipTrigger asChild>
                <code className="font-mono type-meta text-muted-foreground">{event.commitSha.slice(0, 7)}</code>
              </TooltipTrigger>
              <TooltipContent className="font-mono">{event.commitSha}</TooltipContent>
            </Tooltip>
            <CopyButton value={event.commitSha} label="Copy commit SHA" />
          </div>
        ) : (
          <span className="text-faint">—</span>
        ),
    },
    {
      id: "url",
      header: "Link",
      width: "w-24",
      hideBelow: "md",
      cell: (event) => {
        const href = safeExternalHref(event.url);
        return href ? (
          <a
            href={href}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1 type-meta text-link hover:underline"
          >
            Open
            <ExternalLink className="size-3" aria-hidden />
          </a>
        ) : (
          <span className="text-faint">—</span>
        );
      },
    },
    {
      id: "occurredAt",
      header: "Occurred",
      width: "w-32",
      align: "end",
      cell: (event) => <Timestamp iso={event.occurredAt} className="text-muted-foreground" />,
    },
    ...(mayEdit
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-20",
            cell: (event: ChangeEvent) => (
              <div className="flex justify-end">
                <ConfirmDialog
                  title="Delete this change event?"
                  description="It is permanently removed from the project's change timeline."
                  action="Delete event"
                  onConfirm={() => remove.mutateAsync(event)}
                >
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Delete ${event.title}`}
                    className="text-muted-foreground hover:text-destructive-foreground"
                  >
                    <Trash2 />
                  </Button>
                </ConfirmDialog>
              </div>
            ),
          },
        ]
      : []),
  ];

  return (
    <Page>
      <PageHeader
        title="Change events"
        description="Track deploys, configuration updates, feature-flag changes, and incidents alongside your monitoring timeline."
        actions={
          mayEdit && (
            <Button onClick={() => setRecordOpen(true)}>
              <Plus />
              Record change event
            </Button>
          )
        }
      />

      <InboundWebhookSources org={org} project={project} mayEdit={mayEdit} />

      <FilterBar
        active={activeFilters}
        onClear={() => {
          setKindFilter([]);
          setEnvironmentInput("");
          setDebouncedEnvironment("");
        }}
      >
        <SearchField
          value={environmentInput}
          onChange={setEnvironmentInput}
          placeholder="Filter by environment…"
          label="Filter by environment"
        />
        <FacetFilter title="Kind" options={KIND_FACETS} value={kindFilter} onChange={setKindFilter} multiple={false} />
      </FilterBar>

      <DataTable
        label="Change events"
        rows={events.data}
        loading={events.isPending}
        error={events.error}
        onRetry={() => void events.refetch()}
        rowKey={(event) => event.id}
        columns={columns}
        empty={
          activeFilters > 0 ? (
            <EmptyState
              icon={GitCommitHorizontal}
              title="No matching change events"
              description="Try clearing the kind or environment filter to see all recorded changes."
            />
          ) : (
            <EmptyState
              icon={GitCommitHorizontal}
              title="No change events yet"
              description="Record deploys, config changes, or feature flags here or via the API to correlate releases with incidents."
              action={
                mayEdit && (
                  <Button onClick={() => setRecordOpen(true)}>
                    <Plus />
                    Record change event
                  </Button>
                )
              }
            />
          )
        }
      />

      {mayEdit && (
        <RecordChangeEventDialog org={org} project={project} open={recordOpen} onOpenChange={setRecordOpen} />
      )}
    </Page>
  );
}
