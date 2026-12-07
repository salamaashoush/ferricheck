import { createFileRoute } from "@tanstack/react-router";
import { llmsFull } from "#/docs/serve";

export const Route = createFileRoute("/llms-full.txt")({
  server: { handlers: { GET: ({ request }) => llmsFull(request) } },
});
