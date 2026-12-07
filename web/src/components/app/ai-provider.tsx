import { useMutation, useQuery } from "@tanstack/react-query";
import { Cloud, KeyRound, PlugZap, Server, ShieldCheck, Sparkles } from "lucide-react";
import { useId, useState } from "react";
import { ApiError, api, errorMessage, unwrap } from "#/api/client";
import { aiProviderQuery, anthropicKeyQuery, keys } from "#/api/queries";
import type {
  AiAuthMode,
  AiProvider,
  AiProviderTestResult,
  OrgAiProvider,
  OrgAiProviderInput,
  OrgAiProviderTestInput,
} from "#/api/queries";
import { endsOn } from "#/components/app/billing";
import { ConfirmDialog } from "#/components/app/dialog";
import { OptionGroup } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import { RadioCards } from "#/components/app/radio-cards";
import type { RadioCardOption } from "#/components/app/radio-cards";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { StatusDot } from "#/components/app/status";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { useAction } from "#/hooks/use-action";

const DEFAULT_ANTHROPIC_URL = "https://api.anthropic.com";
const DEFAULT_OPENAI_URL = "https://api.openai.com/v1";
const DEFAULT_BEDROCK_REGION = "us-east-1";
const CUSTOM_REGION = "__custom__";

const BEDROCK_REGIONS = [
  { value: "us-east-1", label: "us-east-1 — US East (N. Virginia)" },
  { value: "us-west-2", label: "us-west-2 — US West (Oregon)" },
  { value: "eu-west-1", label: "eu-west-1 — Europe (Ireland)" },
  { value: "eu-central-1", label: "eu-central-1 — Europe (Frankfurt)" },
  { value: "ap-northeast-1", label: "ap-northeast-1 — Asia Pacific (Tokyo)" },
] as const;

const PRESET_REGION_VALUES = new Set<string>(BEDROCK_REGIONS.map((r) => r.value));

const PROVIDER_LABELS: Record<AiProvider, string> = {
  anthropic: "Anthropic",
  openai: "OpenAI & Compatible",
  bedrock: "Amazon Bedrock",
};

const AUTH_MODE_LABELS: Record<AiAuthMode, string> = {
  none: "No auth (local)",
  api_key: "API key",
  bearer: "Bedrock API key (Bearer)",
  sigv4: "AWS SigV4",
};

const PROVIDER_OPTIONS: RadioCardOption<AiProvider>[] = [
  {
    value: "anthropic",
    title: "Anthropic",
    description: "Claude models via the Anthropic API or a compatible proxy.",
    icon: Sparkles,
  },
  {
    value: "openai",
    title: "OpenAI & Compatible",
    description: "OpenAI, Ollama, vLLM, OpenRouter, or any Chat Completions API.",
    icon: Server,
  },
  {
    value: "bedrock",
    title: "Amazon Bedrock",
    description: "Claude, Nova, and Bedrock models via the AWS Converse API.",
    icon: Cloud,
  },
];

type OpenAiPreset = {
  id: string;
  label: string;
  authMode: AiAuthMode;
  baseUrl: string;
  model: string;
};

const OPENAI_PRESETS: readonly OpenAiPreset[] = [
  {
    id: "openai",
    label: "OpenAI",
    authMode: "api_key",
    baseUrl: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
  },
  {
    id: "ollama",
    label: "Ollama (local)",
    authMode: "none",
    baseUrl: "http://localhost:11434/v1",
    model: "llama3.2",
  },
  {
    id: "openrouter",
    label: "OpenRouter",
    authMode: "api_key",
    baseUrl: "https://openrouter.ai/api/v1",
    model: "anthropic/claude-sonnet-4",
  },
  {
    id: "custom",
    label: "Custom",
    authMode: "api_key",
    baseUrl: "",
    model: "",
  },
];

type FormFields = {
  provider: AiProvider;
  authMode: AiAuthMode;
  model: string;
  agentModel: string;
  triageModel: string;
  baseUrl: string;
  awsRegion: string;
};

type SecretFields = {
  apiKey: string;
  accessKeyId: string;
  secretAccessKey: string;
  sessionToken: string;
};

const EMPTY_SECRETS: SecretFields = {
  apiKey: "",
  accessKeyId: "",
  secretAccessKey: "",
  sessionToken: "",
};

type FieldErrorMap = Partial<
  Record<"apiKey" | "accessKeyId" | "secretAccessKey" | "sessionToken" | "baseUrl" | "awsRegion" | "model", string>
>;

function defaultAuthMode(provider: AiProvider): AiAuthMode {
  switch (provider) {
    case "anthropic":
      return "api_key";
    case "openai":
      return "api_key";
    case "bedrock":
      return "bearer";
  }
}

function providerLabel(provider: AiProvider | null | undefined): string {
  return provider ? PROVIDER_LABELS[provider] : "Unknown provider";
}

function authModeLabel(mode: AiAuthMode | null | undefined): string {
  return mode ? AUTH_MODE_LABELS[mode] : "Default auth";
}

function maskedHintLabel(authMode: AiAuthMode | null | undefined, hint: string | null | undefined): string {
  if (authMode === "none") return "No auth (local)";
  if (!hint) return "Stored credentials";
  if (authMode === "sigv4") return `AKIA••••${hint}`;
  return `••••${hint}`;
}

function toFormFields(stored: OrgAiProvider): FormFields {
  if (stored.source === "organization" && stored.provider) {
    const provider = stored.provider;
    return {
      provider,
      authMode: stored.authMode ?? defaultAuthMode(provider),
      model: stored.model ?? "",
      agentModel: stored.agentModel ?? "",
      triageModel: stored.triageModel ?? "",
      baseUrl: stored.baseUrl ?? "",
      awsRegion: provider === "bedrock" ? (stored.awsRegion ?? DEFAULT_BEDROCK_REGION) : "",
    };
  }
  const provider: AiProvider = stored.serverProvider ?? "anthropic";
  return {
    provider,
    authMode: defaultAuthMode(provider),
    model: "",
    agentModel: "",
    triageModel: "",
    baseUrl: "",
    awsRegion: provider === "bedrock" ? DEFAULT_BEDROCK_REGION : "",
  };
}

function trimOrNull(value: string): string | null {
  const trimmed = value.trim();
  return trimmed === "" ? null : trimmed;
}

/**
 * Mirrors server canonicalization (`canonicalize_base_url`): trims whitespace,
 * strips trailing slashes, and collapses official provider defaults to `null`.
 */
function normalizeBaseUrl(
  raw: string | null | undefined,
  provider: AiProvider,
  awsRegion?: string | null,
): string | null {
  const trimmed = (raw ?? "").trim().replace(/\/+$/, "");
  if (!trimmed) return null;
  let normalized = trimmed;
  try {
    normalized = new URL(trimmed).toString().replace(/\/+$/, "");
  } catch {
    // Keep the trimmed value so malformed URLs still register as changed.
  }
  const isDefault =
    (provider === "anthropic" && normalized === DEFAULT_ANTHROPIC_URL) ||
    (provider === "openai" && normalized === DEFAULT_OPENAI_URL) ||
    (provider === "bedrock" &&
      normalized === `https://bedrock-runtime.${(awsRegion ?? "").trim() || DEFAULT_BEDROCK_REGION}.amazonaws.com`);
  return isDefault ? null : normalized;
}

function looksLocalOrPrivateUrl(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  try {
    const url = new URL(trimmed);
    const host = url.hostname.toLowerCase();
    return (
      url.protocol === "http:" ||
      host === "localhost" ||
      host === "127.0.0.1" ||
      host === "::1" ||
      host === "[::1]" ||
      host.endsWith(".local") ||
      host.endsWith(".internal") ||
      host.startsWith("10.") ||
      host.startsWith("192.168.") ||
      /^172\.(1[6-9]|2\d|3[0-1])\./.test(host)
    );
  } catch {
    return false;
  }
}

function StatusBanner({ stored }: { stored: OrgAiProvider }) {
  if (stored.source === "organization" && stored.provider) {
    const authMode = stored.authMode ?? defaultAuthMode(stored.provider);
    return (
      <div className="flex flex-col gap-2.5 rounded-lg border bg-sunken/60 p-4">
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1.5 text-sm font-medium text-ok-foreground">
            <StatusDot tone="ok" />
            Organization override
          </span>
          <Badge variant="secondary">{providerLabel(stored.provider)}</Badge>
          <Badge variant="outline">{authModeLabel(authMode)}</Badge>
          <Badge variant="outline" className="font-mono">
            <KeyRound aria-hidden className="size-3" />
            {maskedHintLabel(authMode, stored.credentialHint)}
          </Badge>
          {stored.updatedAt && (
            <span className="ml-auto type-meta text-muted-foreground">Updated {endsOn(stored.updatedAt)}</span>
          )}
        </div>
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 type-meta text-muted-foreground">
          {stored.model && (
            <span>
              Model: <code className="font-mono text-foreground">{stored.model}</code>
            </span>
          )}
          {stored.provider === "bedrock" && stored.awsRegion && (
            <span>
              Region: <code className="font-mono text-foreground">{stored.awsRegion}</code>
            </span>
          )}
          {stored.baseUrl && (
            <span className="min-w-0 truncate">
              Endpoint: <code className="font-mono text-foreground">{stored.baseUrl}</code>
            </span>
          )}
          {stored.serverProvider && <span>Overrides server default ({providerLabel(stored.serverProvider)}).</span>}
        </div>
      </div>
    );
  }

  if (stored.source === "server" && stored.serverProvider) {
    return (
      <div className="flex flex-col gap-1.5 rounded-lg border bg-sunken/60 p-4">
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1.5 text-sm font-medium text-info-foreground">
            <StatusDot tone="info" />
            Server default
          </span>
          <Badge variant="secondary">{providerLabel(stored.serverProvider)}</Badge>
          {stored.serverModel && (
            <Badge variant="outline" className="font-mono">
              {stored.serverModel}
            </Badge>
          )}
        </div>
        <p className="type-meta text-muted-foreground">
          Inheriting server default ({providerLabel(stored.serverProvider)}). Configure a provider below to override it
          with your organization&apos;s own credentials and models.
        </p>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-1.5 rounded-lg border bg-sunken/60 p-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className="inline-flex items-center gap-1.5 text-sm font-medium text-warn-foreground">
          <StatusDot tone="warn" />
          Not configured
        </span>
      </div>
      <p className="type-meta text-muted-foreground">
        No AI provider is active for this organization. Connect Anthropic, OpenAI (or Ollama, vLLM, OpenRouter), or
        Amazon Bedrock below to enable AI failure explanations, check authoring, and incident triage.
      </p>
    </div>
  );
}

function ReadOnlySummary({ stored, hasPlans }: { stored?: OrgAiProvider; hasPlans: boolean }) {
  return (
    <SettingsCard
      title="AI provider"
      description={
        hasPlans
          ? "Configure your organization's own AI provider for failure explanations, check authoring, and incident triage. Usage on your own provider is billed directly by your provider and does not count against your plan."
          : "Configure an AI provider for this organization to power failure explanations, check authoring, and incident triage."
      }
      hint="Only organization admins with billing permissions can manage AI provider settings."
      readOnly
    >
      {stored ? (
        <StatusBanner stored={stored} />
      ) : (
        <InlineAlert tone="neutral" title="Managed by organization admins">
          You need billing management permissions to view or configure this organization&apos;s AI provider and
          credentials.
        </InlineAlert>
      )}
      {stored?.source === "organization" && stored.provider && (
        <div className="grid gap-4 sm:grid-cols-2">
          <Field>
            <FieldLabel htmlFor="readonly-ai-provider">Provider</FieldLabel>
            <Input id="readonly-ai-provider" value={providerLabel(stored.provider)} readOnly />
          </Field>
          <Field>
            <FieldLabel htmlFor="readonly-ai-auth">Authentication</FieldLabel>
            <Input
              id="readonly-ai-auth"
              value={`${authModeLabel(stored.authMode)} (${maskedHintLabel(stored.authMode, stored.credentialHint)})`}
              readOnly
            />
          </Field>
          {stored.awsRegion && (
            <Field>
              <FieldLabel htmlFor="readonly-ai-region">AWS region</FieldLabel>
              <Input id="readonly-ai-region" className="font-mono" value={stored.awsRegion} readOnly />
            </Field>
          )}
          {stored.baseUrl && (
            <Field>
              <FieldLabel htmlFor="readonly-ai-url">Base URL</FieldLabel>
              <Input id="readonly-ai-url" className="font-mono" value={stored.baseUrl} readOnly />
            </Field>
          )}
          {stored.model && (
            <Field>
              <FieldLabel htmlFor="readonly-ai-model">Model</FieldLabel>
              <Input id="readonly-ai-model" className="font-mono" value={stored.model} readOnly />
            </Field>
          )}
          {stored.agentModel && (
            <Field>
              <FieldLabel htmlFor="readonly-ai-agent-model">Agent model</FieldLabel>
              <Input id="readonly-ai-agent-model" className="font-mono" value={stored.agentModel} readOnly />
            </Field>
          )}
          {stored.triageModel && (
            <Field>
              <FieldLabel htmlFor="readonly-ai-triage-model">Triage model</FieldLabel>
              <Input id="readonly-ai-triage-model" className="font-mono" value={stored.triageModel} readOnly />
            </Field>
          )}
        </div>
      )}
    </SettingsCard>
  );
}

/** Multi-provider per-organization BYOK AI settings card (Anthropic, OpenAI-compatible, Amazon Bedrock). */
export function AiProviderCard({
  org,
  canManage,
  hasPlans = false,
}: {
  org: string;
  canManage: boolean;
  hasPlans?: boolean;
}) {
  const query = useQuery({ ...aiProviderQuery(org), enabled: canManage });

  if (!canManage) {
    return <ReadOnlySummary stored={query.data} hasPlans={hasPlans} />;
  }

  if (query.isPending) {
    return (
      <SettingsCard title="AI provider" description="Loading your organization's AI provider configuration.">
        <div className="flex flex-col gap-4">
          <Skeleton className="h-16 w-full" />
          <div className="grid gap-3 sm:grid-cols-3">
            <Skeleton className="h-24 w-full" />
            <Skeleton className="h-24 w-full" />
            <Skeleton className="h-24 w-full" />
          </div>
          <Skeleton className="h-10 max-w-md" />
        </div>
      </SettingsCard>
    );
  }

  if (query.isError || !query.data) {
    return (
      <SettingsCard
        title="AI provider"
        error={query.error ?? new Error("Could not load AI provider configuration")}
        errorTitle="Could not load AI provider"
      />
    );
  }

  return <AiProviderEditor org={org} stored={query.data} hasPlans={hasPlans} />;
}

function AiProviderEditor({ org, stored, hasPlans }: { org: string; stored: OrgAiProvider; hasPlans: boolean }) {
  const idPrefix = useId();
  const savedFields = toFormFields(stored);
  const { draft, setDraft, dirty: fieldsDirty, update, commit } = useDraft<FormFields>(savedFields);
  const [secrets, setSecrets] = useState<SecretFields>(EMPTY_SECRETS);
  const [customRegionOpen, setCustomRegionOpen] = useState(
    () => draft.provider === "bedrock" && Boolean(draft.awsRegion) && !PRESET_REGION_VALUES.has(draft.awsRegion),
  );
  const [fieldErrors, setFieldErrors] = useState<FieldErrorMap>({});
  const [testResult, setTestResult] = useState<AiProviderTestResult | null>(null);
  const [testError, setTestError] = useState<unknown>(null);

  const hasSecretEdits = Boolean(
    secrets.apiKey.trim() ||
    secrets.accessKeyId.trim() ||
    secrets.secretAccessKey.trim() ||
    secrets.sessionToken.trim(),
  );
  const isDirty = fieldsDirty || hasSecretEdits;

  const savedBaseUrl =
    stored.source === "organization" && stored.provider
      ? normalizeBaseUrl(stored.baseUrl, stored.provider, stored.awsRegion)
      : null;
  const draftBaseUrl = normalizeBaseUrl(draft.baseUrl, draft.provider, draft.awsRegion);

  const isSwitching =
    stored.source === "organization" && (stored.provider !== draft.provider || stored.authMode !== draft.authMode);

  const baseUrlChanged =
    stored.source === "organization" &&
    stored.hasCredentials &&
    !isSwitching &&
    draft.authMode !== "none" &&
    savedBaseUrl !== draftBaseUrl;

  const canPreserveCredentials =
    stored.source === "organization" &&
    stored.hasCredentials &&
    stored.provider === draft.provider &&
    stored.authMode === draft.authMode &&
    savedBaseUrl === draftBaseUrl;

  const clearFeedback = () => {
    setFieldErrors({});
    setTestResult(null);
    setTestError(null);
  };

  const updateFields = (patch: Partial<FormFields>) => {
    clearFeedback();
    update(patch);
  };

  const updateSecrets = (patch: Partial<SecretFields>) => {
    clearFeedback();
    setSecrets((current) => ({ ...current, ...patch }));
  };

  const handleProviderChange = (nextProvider: AiProvider) => {
    if (nextProvider === draft.provider) return;
    clearFeedback();
    setSecrets(EMPTY_SECRETS);
    if (stored.source === "organization" && stored.provider === nextProvider) {
      const restored = toFormFields(stored);
      setDraft(restored);
      setCustomRegionOpen(
        nextProvider === "bedrock" && Boolean(restored.awsRegion) && !PRESET_REGION_VALUES.has(restored.awsRegion),
      );
      return;
    }
    const nextRegion = nextProvider === "bedrock" ? DEFAULT_BEDROCK_REGION : "";
    setCustomRegionOpen(false);
    setDraft({
      provider: nextProvider,
      authMode: defaultAuthMode(nextProvider),
      model: "",
      agentModel: "",
      triageModel: "",
      baseUrl: "",
      awsRegion: nextRegion,
    });
  };

  const handleAuthModeChange = (nextMode: string) => {
    if (!nextMode || nextMode === draft.authMode) return;
    clearFeedback();
    setSecrets(EMPTY_SECRETS);
    update({ authMode: nextMode as AiAuthMode });
  };

  const applyOpenAiPreset = (preset: OpenAiPreset) => {
    clearFeedback();
    if (preset.authMode !== draft.authMode) {
      setSecrets(EMPTY_SECRETS);
    }
    update({
      authMode: preset.authMode,
      baseUrl: preset.baseUrl,
      model: preset.model,
    });
  };

  const validateForm = (): FieldErrorMap => {
    const errors: FieldErrorMap = {};
    if (draft.provider === "openai" && draft.authMode === "none" && !draft.baseUrl.trim()) {
      errors.baseUrl = "A custom base URL is required when OpenAI-compatible authentication is disabled.";
    }
    if (draft.provider === "bedrock" && !draft.awsRegion.trim()) {
      errors.awsRegion = "AWS region is required (for example us-east-1).";
    }
    if (draft.authMode === "api_key" || draft.authMode === "bearer") {
      if (!canPreserveCredentials && !secrets.apiKey.trim()) {
        errors.apiKey = baseUrlChanged
          ? "Changing the endpoint URL requires re-entering credentials."
          : isSwitching
            ? "Fresh credentials are required when switching provider or auth mode."
            : draft.authMode === "bearer"
              ? "Bedrock API key is required."
              : "API key is required.";
      }
    } else if (draft.authMode === "sigv4") {
      const anySigv4 = Boolean(
        secrets.accessKeyId.trim() || secrets.secretAccessKey.trim() || secrets.sessionToken.trim(),
      );
      if (!canPreserveCredentials || anySigv4) {
        if (!secrets.accessKeyId.trim()) {
          errors.accessKeyId =
            baseUrlChanged && !anySigv4
              ? "Changing the endpoint URL requires re-entering credentials."
              : isSwitching && !anySigv4
                ? "Fresh credentials are required when switching provider or auth mode."
                : "AWS access key ID is required for SigV4.";
        }
        if (!secrets.secretAccessKey.trim()) {
          errors.secretAccessKey = "AWS secret access key is required for SigV4.";
        }
      }
    }
    return errors;
  };

  const buildSaveBody = (): OrgAiProviderInput => {
    const body: OrgAiProviderInput = {
      provider: draft.provider,
      authMode: draft.authMode,
      model: trimOrNull(draft.model),
      agentModel: trimOrNull(draft.agentModel),
      triageModel: trimOrNull(draft.triageModel),
      baseUrl: trimOrNull(draft.baseUrl),
      awsRegion: draft.provider === "bedrock" ? trimOrNull(draft.awsRegion) : null,
    };
    if (draft.authMode === "api_key" || draft.authMode === "bearer") {
      const key = secrets.apiKey.trim();
      if (key) body.apiKey = key;
    } else if (draft.authMode === "sigv4") {
      const accessKeyId = secrets.accessKeyId.trim();
      const secretAccessKey = secrets.secretAccessKey.trim();
      const sessionToken = secrets.sessionToken.trim();
      if (accessKeyId) body.accessKeyId = accessKeyId;
      if (secretAccessKey) body.secretAccessKey = secretAccessKey;
      if (sessionToken) body.sessionToken = sessionToken;
    }
    return body;
  };

  const testSavedConfig = stored.source === "organization" && !isDirty && !baseUrlChanged;

  const buildTestBody = (): OrgAiProviderTestInput => {
    if (testSavedConfig) {
      return {};
    }
    const body: OrgAiProviderTestInput = {
      provider: draft.provider,
      authMode: draft.authMode,
      model: trimOrNull(draft.model),
      baseUrl: trimOrNull(draft.baseUrl),
      awsRegion: draft.provider === "bedrock" ? trimOrNull(draft.awsRegion) : null,
    };
    if (draft.authMode === "api_key" || draft.authMode === "bearer") {
      const key = secrets.apiKey.trim();
      if (key) body.apiKey = key;
    } else if (draft.authMode === "sigv4") {
      const accessKeyId = secrets.accessKeyId.trim();
      const secretAccessKey = secrets.secretAccessKey.trim();
      const sessionToken = secrets.sessionToken.trim();
      if (accessKeyId) body.accessKeyId = accessKeyId;
      if (secretAccessKey) body.secretAccessKey = secretAccessKey;
      if (sessionToken) body.sessionToken = sessionToken;
    }
    return body;
  };

  const invalidates = [aiProviderQuery(org).queryKey, anthropicKeyQuery(org).queryKey, keys.org(org), keys.me];

  const save = useAction(
    (body: OrgAiProviderInput) =>
      unwrap(api.PUT("/api/v1/orgs/{org}/ai-provider", { params: { path: { org } }, body })),
    {
      invalidates,
      success: (updated) => `${providerLabel(updated.provider)} provider saved`,
      onSuccess: (updated) => {
        const nextFields = toFormFields(updated);
        commit(nextFields);
        setSecrets(EMPTY_SECRETS);
        setFieldErrors({});
        setTestResult(null);
        setTestError(null);
        setCustomRegionOpen(
          nextFields.provider === "bedrock" &&
            Boolean(nextFields.awsRegion) &&
            !PRESET_REGION_VALUES.has(nextFields.awsRegion),
        );
      },
      inline: true,
    },
  );

  const remove = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/ai-provider", { params: { path: { org } } })), {
    invalidates,
    success: "Organization AI provider removed",
    onSuccess: () => {
      const cleared: OrgAiProvider = {
        ...stored,
        source: stored.serverProvider ? "server" : "none",
        provider: stored.serverProvider ?? null,
        authMode: null,
        model: null,
        agentModel: null,
        triageModel: null,
        baseUrl: null,
        awsRegion: null,
        hasCredentials: false,
        credentialHint: null,
        updatedAt: null,
      };
      commit(toFormFields(cleared));
      setSecrets(EMPTY_SECRETS);
      setFieldErrors({});
      setTestResult(null);
      setTestError(null);
      setCustomRegionOpen(false);
    },
  });

  const testConnection = useMutation({
    mutationFn: (body: OrgAiProviderTestInput) =>
      unwrap(api.POST("/api/v1/orgs/{org}/ai-provider/test", { params: { path: { org } }, body })),
    onSuccess: (result) => {
      setTestError(null);
      setTestResult(result);
    },
    onError: (error) => {
      setTestResult(null);
      setTestError(error);
    },
  });

  const handleSave = () => {
    const errors = validateForm();
    if (Object.keys(errors).length > 0) {
      setFieldErrors(errors);
      return;
    }
    setFieldErrors({});
    save.mutate(buildSaveBody());
  };

  const handleTest = () => {
    if (!testSavedConfig) {
      const errors = validateForm();
      if (Object.keys(errors).length > 0) {
        setFieldErrors(errors);
        return;
      }
    }
    setFieldErrors({});
    setTestResult(null);
    setTestError(null);
    testConnection.mutate(buildTestBody());
  };

  const serverFieldError =
    save.error instanceof ApiError && save.error.field ? { [save.error.field]: errorMessage(save.error) } : {};
  const mergedFieldErrors: FieldErrorMap = { ...serverFieldError, ...fieldErrors };

  const storedHintText = stored.credentialHint
    ? `Leave blank to keep stored credential (${maskedHintLabel(draft.authMode, stored.credentialHint)})`
    : "Leave blank to keep stored credential";

  const showPrivateEgressWarning =
    !stored.allowPrivateEgress && draft.baseUrl.trim() !== "" && looksLocalOrPrivateUrl(draft.baseUrl);

  const effectiveBedrockRegion = draft.awsRegion.trim() || DEFAULT_BEDROCK_REGION;
  const regionSelectValue =
    customRegionOpen || (draft.awsRegion && !PRESET_REGION_VALUES.has(draft.awsRegion))
      ? CUSTOM_REGION
      : draft.awsRegion || DEFAULT_BEDROCK_REGION;

  const hasAdvancedModels = Boolean(draft.agentModel.trim() || draft.triageModel.trim());
  const advancedSummary = (() => {
    const parts: string[] = [];
    if (draft.agentModel.trim()) parts.push(`Agent: ${draft.agentModel.trim()}`);
    if (draft.triageModel.trim()) parts.push(`Triage: ${draft.triageModel.trim()}`);
    return parts.length > 0 ? parts.join(" · ") : "Using default model";
  })();

  const modelPlaceholder =
    draft.provider === "anthropic"
      ? "claude-sonnet-4-6"
      : draft.provider === "openai"
        ? draft.authMode === "none"
          ? "llama3.2"
          : "gpt-4o-mini"
        : "us.anthropic.claude-sonnet-4-6";

  const agentModelPlaceholder =
    draft.provider === "anthropic"
      ? "claude-sonnet-4-6"
      : draft.provider === "openai"
        ? draft.authMode === "none"
          ? "llama3.2"
          : "gpt-4o"
        : "us.anthropic.claude-sonnet-4-6";

  const triageModelPlaceholder =
    draft.provider === "anthropic"
      ? "claude-haiku-4-5"
      : draft.provider === "openai"
        ? draft.authMode === "none"
          ? "llama3.2"
          : "gpt-4o-mini"
        : "us.anthropic.claude-haiku-4-5-20251001-v1:0";

  const removeDescription = stored.serverProvider
    ? hasPlans
      ? "Failure explanations, check authoring, and incident triage will fall back to ferricheck's default provider, within your plan's limits."
      : `Failure explanations, check authoring, and incident triage will fall back to the server default (${providerLabel(stored.serverProvider)}).`
    : hasPlans
      ? "Failure explanations, check authoring, and incident triage will fall back to ferricheck's default provider, if configured."
      : "No server default AI provider is configured, so AI features will be disabled for this organization until a provider is configured.";

  return (
    <SettingsCard
      title="AI provider"
      description={
        hasPlans
          ? "Connect your organization's own Anthropic, OpenAI-compatible, or Amazon Bedrock provider. Calls go directly to your provider and do not count against your plan."
          : "Configure a per-organization AI provider (Anthropic, OpenAI-compatible, or Amazon Bedrock) for failure explanations, check authoring, and incident triage."
      }
      hint={
        <span className="inline-flex items-center gap-1.5">
          <ShieldCheck aria-hidden className="size-3.5 shrink-0" />
          Credentials are stored encrypted and never shown again.
        </span>
      }
      save={{
        dirty: isDirty,
        pending: save.isPending,
        onSave: handleSave,
        label: "Save provider",
      }}
      error={save.error}
      errorTitle="Provider not saved"
      actions={
        <>
          {stored.source === "organization" && (
            <ConfirmDialog
              title="Remove organization AI provider?"
              description={removeDescription}
              action="Remove override"
              onConfirm={() => remove.mutateAsync(undefined)}
            >
              <Button type="button" variant="outline" size="sm" disabled={save.isPending || testConnection.isPending}>
                Remove override
              </Button>
            </ConfirmDialog>
          )}
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={handleTest}
            disabled={testConnection.isPending || save.isPending}
            aria-busy={testConnection.isPending || undefined}
          >
            {testConnection.isPending ? <Spinner /> : <PlugZap aria-hidden className="size-3.5" />}
            Test connection
          </Button>
        </>
      }
    >
      <StatusBanner stored={stored} />

      <RadioCards
        legend="Provider"
        name={`${idPrefix}-provider`}
        value={draft.provider}
        onValueChange={handleProviderChange}
        options={PROVIDER_OPTIONS}
        columns={3}
      />

      {draft.provider === "openai" && (
        <div className="flex flex-col gap-2">
          <span className="text-sm font-medium">Quick-fill preset</span>
          <div className="flex flex-wrap items-center gap-2">
            {OPENAI_PRESETS.map((preset) => {
              const active =
                preset.id !== "custom" &&
                draft.authMode === preset.authMode &&
                draft.baseUrl.trim() === preset.baseUrl &&
                draft.model.trim() === preset.model;
              return (
                <Button
                  key={preset.id}
                  type="button"
                  size="sm"
                  variant={active ? "secondary" : "outline"}
                  onClick={() => applyOpenAiPreset(preset)}
                >
                  {preset.label}
                </Button>
              );
            })}
          </div>
        </div>
      )}

      {draft.provider === "openai" && (
        <Field>
          <FieldLabel>Authentication</FieldLabel>
          <ToggleGroup
            type="single"
            variant="outline"
            value={draft.authMode}
            onValueChange={handleAuthModeChange}
            aria-label="OpenAI-compatible authentication mode"
          >
            <ToggleGroupItem value="api_key">API Key</ToggleGroupItem>
            <ToggleGroupItem value="none">None (local Ollama / vLLM)</ToggleGroupItem>
          </ToggleGroup>
        </Field>
      )}

      {draft.provider === "bedrock" && (
        <Field>
          <FieldLabel>Authentication</FieldLabel>
          <ToggleGroup
            type="single"
            variant="outline"
            value={draft.authMode}
            onValueChange={handleAuthModeChange}
            aria-label="Amazon Bedrock authentication mode"
          >
            <ToggleGroupItem value="bearer">Bedrock API Key (Bearer)</ToggleGroupItem>
            <ToggleGroupItem value="sigv4">AWS SigV4 (Access Key)</ToggleGroupItem>
          </ToggleGroup>
        </Field>
      )}

      {draft.provider === "bedrock" && (
        <div className="flex flex-col gap-3">
          <Field data-invalid={Boolean(mergedFieldErrors.awsRegion) || undefined}>
            <FieldLabel htmlFor={`${idPrefix}-region`}>AWS region</FieldLabel>
            <Select
              value={regionSelectValue}
              onValueChange={(value) => {
                if (value === CUSTOM_REGION) {
                  setCustomRegionOpen(true);
                  if (PRESET_REGION_VALUES.has(draft.awsRegion)) {
                    updateFields({ awsRegion: "" });
                  }
                } else {
                  setCustomRegionOpen(false);
                  updateFields({ awsRegion: value });
                }
              }}
            >
              <SelectTrigger id={`${idPrefix}-region`} className="w-full max-w-md font-mono">
                <SelectValue placeholder="Select an AWS region" />
              </SelectTrigger>
              <SelectContent>
                {BEDROCK_REGIONS.map((region) => (
                  <SelectItem key={region.value} value={region.value}>
                    {region.label}
                  </SelectItem>
                ))}
                <SelectItem value={CUSTOM_REGION}>Custom region…</SelectItem>
              </SelectContent>
            </Select>
            {regionSelectValue === CUSTOM_REGION && (
              <Input
                id={`${idPrefix}-region-custom`}
                value={draft.awsRegion}
                onChange={(event) => updateFields({ awsRegion: event.target.value })}
                placeholder="ap-southeast-2"
                spellCheck={false}
                autoCapitalize="none"
                autoComplete="off"
                aria-invalid={Boolean(mergedFieldErrors.awsRegion) || undefined}
                className="max-w-md font-mono"
              />
            )}
            {mergedFieldErrors.awsRegion ? (
              <FieldError>{mergedFieldErrors.awsRegion}</FieldError>
            ) : (
              <FieldDescription>AWS region hosting your Amazon Bedrock runtime endpoint.</FieldDescription>
            )}
          </Field>
        </div>
      )}

      {(draft.authMode === "api_key" || draft.authMode === "bearer") && (
        <Field data-invalid={Boolean(mergedFieldErrors.apiKey) || undefined}>
          <FieldLabel htmlFor={`${idPrefix}-api-key`}>
            {draft.authMode === "bearer" ? "Bedrock API key (Bearer token)" : "API key"}
          </FieldLabel>
          <Input
            id={`${idPrefix}-api-key`}
            type="password"
            autoComplete="off"
            spellCheck={false}
            placeholder={
              canPreserveCredentials
                ? storedHintText
                : draft.provider === "anthropic"
                  ? "sk-ant-..."
                  : draft.provider === "bedrock"
                    ? "ABSK..."
                    : "sk-..."
            }
            aria-invalid={Boolean(mergedFieldErrors.apiKey) || undefined}
            className="max-w-lg font-mono"
            value={secrets.apiKey}
            onChange={(event) => updateSecrets({ apiKey: event.target.value })}
          />
          {mergedFieldErrors.apiKey ? (
            <FieldError>{mergedFieldErrors.apiKey}</FieldError>
          ) : canPreserveCredentials ? (
            <FieldDescription>
              Leave blank to keep the stored credential ({maskedHintLabel(draft.authMode, stored.credentialHint)}) when
              updating models.
            </FieldDescription>
          ) : baseUrlChanged ? (
            <FieldDescription>Changing the endpoint URL requires re-entering credentials.</FieldDescription>
          ) : isSwitching ? (
            <FieldDescription>
              Switching provider or authentication mode requires entering fresh credentials.
            </FieldDescription>
          ) : null}
        </Field>
      )}

      {draft.provider === "bedrock" && draft.authMode === "sigv4" && (
        <div className="flex flex-col gap-4">
          <Field data-invalid={Boolean(mergedFieldErrors.accessKeyId) || undefined}>
            <FieldLabel htmlFor={`${idPrefix}-access-key-id`}>AWS access key ID</FieldLabel>
            <Input
              id={`${idPrefix}-access-key-id`}
              type="password"
              autoComplete="off"
              spellCheck={false}
              placeholder={canPreserveCredentials ? storedHintText : "AKIA..."}
              aria-invalid={Boolean(mergedFieldErrors.accessKeyId) || undefined}
              className="max-w-lg font-mono"
              value={secrets.accessKeyId}
              onChange={(event) => updateSecrets({ accessKeyId: event.target.value })}
            />
            {mergedFieldErrors.accessKeyId ? (
              <FieldError>{mergedFieldErrors.accessKeyId}</FieldError>
            ) : canPreserveCredentials ? (
              <FieldDescription>
                Leave both key fields blank to keep the stored SigV4 credentials (
                {maskedHintLabel("sigv4", stored.credentialHint)}).
              </FieldDescription>
            ) : baseUrlChanged ? (
              <FieldDescription>Changing the endpoint URL requires re-entering credentials.</FieldDescription>
            ) : isSwitching ? (
              <FieldDescription>
                Switching provider or authentication mode requires entering fresh AWS credentials.
              </FieldDescription>
            ) : null}
          </Field>

          <Field data-invalid={Boolean(mergedFieldErrors.secretAccessKey) || undefined}>
            <FieldLabel htmlFor={`${idPrefix}-secret-access-key`}>AWS secret access key</FieldLabel>
            <Input
              id={`${idPrefix}-secret-access-key`}
              type="password"
              autoComplete="off"
              spellCheck={false}
              placeholder={canPreserveCredentials ? "Leave blank to keep stored secret" : "Enter AWS secret access key"}
              aria-invalid={Boolean(mergedFieldErrors.secretAccessKey) || undefined}
              className="max-w-lg font-mono"
              value={secrets.secretAccessKey}
              onChange={(event) => updateSecrets({ secretAccessKey: event.target.value })}
            />
            {mergedFieldErrors.secretAccessKey && <FieldError>{mergedFieldErrors.secretAccessKey}</FieldError>}
          </Field>

          <Field data-invalid={Boolean(mergedFieldErrors.sessionToken) || undefined}>
            <FieldLabel htmlFor={`${idPrefix}-session-token`}>AWS session token (optional)</FieldLabel>
            <Input
              id={`${idPrefix}-session-token`}
              type="password"
              autoComplete="off"
              spellCheck={false}
              placeholder="Optional STS session token"
              aria-invalid={Boolean(mergedFieldErrors.sessionToken) || undefined}
              className="max-w-lg font-mono"
              value={secrets.sessionToken}
              onChange={(event) => updateSecrets({ sessionToken: event.target.value })}
            />
            {mergedFieldErrors.sessionToken ? (
              <FieldError>{mergedFieldErrors.sessionToken}</FieldError>
            ) : (
              <FieldDescription>Only needed when using temporary AWS STS credentials.</FieldDescription>
            )}
          </Field>
        </div>
      )}

      <Field data-invalid={Boolean(mergedFieldErrors.baseUrl) || undefined}>
        <FieldLabel htmlFor={`${idPrefix}-base-url`}>
          {draft.provider === "openai" && draft.authMode === "none"
            ? "Base URL"
            : draft.provider === "bedrock"
              ? "VPC / custom endpoint URL (optional)"
              : "Base URL (optional)"}
        </FieldLabel>
        <Input
          id={`${idPrefix}-base-url`}
          type="url"
          autoComplete="off"
          spellCheck={false}
          placeholder={
            draft.provider === "anthropic"
              ? "https://api.anthropic.com"
              : draft.provider === "openai"
                ? draft.authMode === "none"
                  ? "http://localhost:11434/v1"
                  : "https://api.openai.com/v1"
                : `https://bedrock-runtime.${effectiveBedrockRegion}.amazonaws.com`
          }
          aria-invalid={Boolean(mergedFieldErrors.baseUrl) || undefined}
          className="max-w-lg font-mono"
          value={draft.baseUrl}
          onChange={(event) => updateFields({ baseUrl: event.target.value })}
        />
        {mergedFieldErrors.baseUrl ? (
          <FieldError>{mergedFieldErrors.baseUrl}</FieldError>
        ) : baseUrlChanged ? (
          <FieldDescription>Changing the endpoint URL requires re-entering credentials.</FieldDescription>
        ) : (
          <FieldDescription>
            {draft.provider === "anthropic"
              ? "Leave blank to use Anthropic's default API, or specify an enterprise gateway or proxy."
              : draft.provider === "openai"
                ? draft.authMode === "none"
                  ? "Required for unauthenticated local endpoints such as Ollama or vLLM."
                  : "Leave blank for OpenAI's default API, or point to OpenRouter, Ollama, vLLM, or another OpenAI-compatible gateway."
                : "Leave blank to use the standard AWS Bedrock regional runtime endpoint."}
          </FieldDescription>
        )}
      </Field>

      {showPrivateEgressWarning && (
        <InlineAlert tone="warn" title="Private network egress is disabled">
          This server blocks HTTP and private/localhost addresses by default. Ask a server administrator to enable
          private egress if you intend to reach a local Ollama or vLLM server.
        </InlineAlert>
      )}

      <Field data-invalid={Boolean(mergedFieldErrors.model) || undefined}>
        <FieldLabel htmlFor={`${idPrefix}-model`}>
          {draft.provider === "bedrock" ? "Model ID (optional)" : "Model (optional)"}
        </FieldLabel>
        <Input
          id={`${idPrefix}-model`}
          autoComplete="off"
          spellCheck={false}
          placeholder={modelPlaceholder}
          aria-invalid={Boolean(mergedFieldErrors.model) || undefined}
          className="max-w-lg font-mono"
          value={draft.model}
          onChange={(event) => updateFields({ model: event.target.value })}
        />
        {mergedFieldErrors.model ? (
          <FieldError>{mergedFieldErrors.model}</FieldError>
        ) : (
          <FieldDescription>
            {draft.provider === "bedrock"
              ? "Bedrock model ID or cross-region inference profile (for example us.anthropic.claude-sonnet-4-6 or amazon.nova-pro-v1:0)."
              : "Leave blank to use the provider's default model."}
          </FieldDescription>
        )}
      </Field>

      <OptionGroup
        title="Advanced model overrides"
        defaultOpen={hasAdvancedModels}
        summary={advancedSummary}
        invalid={
          save.error instanceof ApiError &&
          (save.error.field === "agentModel" ||
            save.error.field === "triageModel" ||
            save.error.field === "agent_model" ||
            save.error.field === "triage_model")
        }
      >
        <Field>
          <FieldLabel htmlFor={`${idPrefix}-agent-model`}>Agent model (optional)</FieldLabel>
          <Input
            id={`${idPrefix}-agent-model`}
            autoComplete="off"
            spellCheck={false}
            placeholder={agentModelPlaceholder}
            className="max-w-lg font-mono"
            value={draft.agentModel}
            onChange={(event) => updateFields({ agentModel: event.target.value })}
          />
          <FieldDescription>
            Model used for multi-step check authoring and incident investigation agent runs.
          </FieldDescription>
        </Field>

        <Field>
          <FieldLabel htmlFor={`${idPrefix}-triage-model`}>Triage model (optional)</FieldLabel>
          <Input
            id={`${idPrefix}-triage-model`}
            autoComplete="off"
            spellCheck={false}
            placeholder={triageModelPlaceholder}
            className="max-w-lg font-mono"
            value={draft.triageModel}
            onChange={(event) => updateFields({ triageModel: event.target.value })}
          />
          <FieldDescription>Faster, lower-cost model used for automated failure triage.</FieldDescription>
        </Field>
      </OptionGroup>

      {testResult && (
        <InlineAlert
          tone={testResult.ok ? "ok" : "bad"}
          title={
            testResult.ok ? `Connected in ${testResult.latencyMs} ms` : `Connection failed (${testResult.latencyMs} ms)`
          }
        >
          {testResult.ok
            ? `${providerLabel(testResult.provider)} · ${testResult.model}`
            : (testResult.error ?? "The provider rejected the connection probe.")}
        </InlineAlert>
      )}

      {testError ? (
        <InlineAlert tone="bad" title="Connection test failed">
          {errorMessage(testError)}
        </InlineAlert>
      ) : null}
    </SettingsCard>
  );
}
