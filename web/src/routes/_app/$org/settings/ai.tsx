import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { aiProviderQuery, orgQuery } from "#/api/queries";
import { AiProviderCard } from "#/components/app/ai-provider";
import { DocsLink } from "#/components/app/docs-link";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useServerMeta } from "#/lib/meta";

export const Route = createFileRoute("/_app/$org/settings/ai")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if ((organization.can as readonly string[]).includes("ai.manage")) {
      await context.queryClient.ensureQueryData(aiProviderQuery(params.org));
    }
  },
  staticData: { crumb: "AI" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: AiSettings,
});

function SelfHostedAiNote() {
  return (
    <SettingsCard
      title="Server-wide AI providers"
      description={
        <>
          On a self-hosted server, you can configure a default server-wide provider using Anthropic (
          <code className="font-mono type-meta text-foreground">FERRICHECK_AI_PROVIDER=anthropic</code>), Amazon Bedrock
          (<code className="font-mono type-meta text-foreground">FERRICHECK_AI_PROVIDER=bedrock</code>), or any
          OpenAI-compatible endpoint (OpenAI, Ollama, OpenRouter, vLLM) via{" "}
          <code className="font-mono type-meta text-foreground">FERRICHECK_AI_PROVIDER=openai</code> and{" "}
          <code className="font-mono type-meta text-foreground">FERRICHECK_AI_BASE_URL</code>. Any organization can
          override the server default above with its own Anthropic, OpenAI-compatible, or Amazon Bedrock credentials and
          model configuration.
        </>
      }
      hint={<DocsLink to="/docs/self-hosting/configuration">Server configuration reference</DocsLink>}
    />
  );
}

function AiSettings() {
  const { org } = Route.useParams();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const meta = useServerMeta();
  const canManage = (organization.can as readonly string[]).includes("ai.manage");
  return (
    <>
      <PageHeader
        title="AI"
        description="Bring your own Anthropic, OpenAI-compatible, or Amazon Bedrock provider for failure explanations, check authoring, and autonomous incident triage."
      />
      <AiProviderCard org={org} canManage={canManage} hasPlans={meta.plans} />
      {!meta.plans && <SelfHostedAiNote />}
    </>
  );
}
