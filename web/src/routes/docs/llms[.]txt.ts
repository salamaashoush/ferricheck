import { createFileRoute } from "@tanstack/react-router";
import { llmsIndex } from "#/docs/serve";

export const Route = createFileRoute("/docs/llms.txt")({
  server: { handlers: { GET: ({ request }) => llmsIndex(request) } },
});
