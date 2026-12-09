import { createFileRoute } from "@tanstack/react-router";
import { agentSetupPrompt } from "#/docs/serve";

export const Route = createFileRoute("/agent-setup/prompt.md")({
  server: { handlers: { GET: ({ request }) => agentSetupPrompt(request) } },
});
