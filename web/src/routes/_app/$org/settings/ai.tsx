import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import { anthropicKeyQuery, keys, orgQuery } from "#/api/queries";
import { endsOn } from "#/components/app/billing";
import { ConfirmDialog } from "#/components/app/dialog";
import { DocsLink } from "#/components/app/docs-link";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { useAction } from "#/hooks/use-action";
import { useServerMeta } from "#/lib/meta";

export const Route = createFileRoute("/_app/$org/settings/ai")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(anthropicKeyQuery(params.org)),
    ]),
  staticData: { crumb: "AI" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: AiSettings,
});

/** The organization's own Anthropic key: write-only, shown by its last four characters. */
function AnthropicKey({ org, hasPlans }: { org: string; hasPlans: boolean }) {
  const stored = useSuspenseQuery(anthropicKeyQuery(org)).data;
  const [key, setKey] = useState("");
  const invalidates = [keys.org(org)];
  const save = useAction(
    () => unwrap(api.PUT("/api/v1/orgs/{org}/anthropic-key", { params: { path: { org } }, body: { key: key.trim() } })),
    { invalidates, success: "Anthropic key saved", onSuccess: () => setKey(""), inline: true },
  );
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/anthropic-key", { params: { path: { org } } })),
    {
      invalidates,
      success: "Anthropic key removed",
    },
  );
  return (
    <SettingsCard
      title="Anthropic API key"
      description={
        hasPlans
          ? "With the organization's own key, failure explanations and the agent call Anthropic with it: Anthropic bills the organization directly, and nothing counts against the plan."
          : "Configure an Anthropic API key for this organization to enable AI failure explanations and the built-in check-authoring and incident agents."
      }
      hint="The key is stored encrypted and never shown again."
      save={{
        dirty: key.trim() !== "",
        pending: save.isPending,
        onSave: () => save.mutate(undefined),
        label: stored.set ? "Replace key" : "Save key",
      }}
      error={save.error}
      errorTitle="Key not saved"
      actions={
        stored.set && (
          <ConfirmDialog
            title="Remove the Anthropic key?"
            description={
              hasPlans
                ? "Explanations and the agent go back to ferricheck's key, within the plan's explanations and agent credit."
                : "Explanations and the built-in agent will fall back to the server's configured key, if any."
            }
            action="Remove key"
            onConfirm={() => remove.mutateAsync(undefined)}
          >
            <Button variant="outline">Remove key</Button>
          </ConfirmDialog>
        )
      }
    >
      <Field>
        <FieldLabel htmlFor="anthropic-key">{stored.set ? "Replace the key" : "Key"}</FieldLabel>
        <Input
          id="anthropic-key"
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder={stored.set ? `sk-ant-…${stored.hint ?? ""}` : "sk-ant-…"}
          className="max-w-md font-mono"
          value={key}
          onChange={(event) => setKey(event.target.value)}
        />
        {stored.set && stored.setAt && (
          <FieldDescription>
            A key ending in {stored.hint} has been in use since {endsOn(stored.setAt)}.
          </FieldDescription>
        )}
      </Field>
    </SettingsCard>
  );
}

function SelfHostedAiNote() {
  return (
    <SettingsCard
      title="Server-wide AI providers"
      description={
        <>
          On a self-hosted server, you can configure a default server-wide provider using Anthropic, Amazon Bedrock (
          <code className="font-mono type-meta text-foreground">FERRICHECK_AI_PROVIDER=bedrock</code>), or any
          OpenAI-compatible endpoint (OpenAI, Ollama, OpenRouter, vLLM) via{" "}
          <code className="font-mono type-meta text-foreground">FERRICHECK_AI_PROVIDER=openai</code> and{" "}
          <code className="font-mono type-meta text-foreground">FERRICHECK_AI_BASE_URL</code>. Per-organization BYOK
          Anthropic keys can still be managed above and override the server default for this organization.
        </>
      }
      hint={<DocsLink to="/docs/self-hosting/configuration">Server configuration reference</DocsLink>}
    />
  );
}

function AiSettings() {
  const { org } = Route.useParams();
  const meta = useServerMeta();
  return (
    <>
      <PageHeader
        title="AI"
        description="Bring your own Anthropic API key for failure explanations, check authoring, and autonomous incident triage."
      />
      <AnthropicKey org={org} hasPlans={meta.plans} />
      {!meta.plans && <SelfHostedAiNote />}
    </>
  );
}
