import type { Schemas } from "#/api/client";

type CheckKind = Schemas["CheckKind"];

/** Grouped by execution family for the check-kind picker and filters. */
export const KIND_GROUPS: { label: string; kinds: CheckKind[] }[] = [
  { label: "APIs and jobs", kinds: ["http", "multistep", "heartbeat"] },
  { label: "Browser", kinds: ["browser", "performance", "accessibility", "audit", "heap"] },
  { label: "AI and MCP", kinds: ["mcp", "llm", "webmcp"] },
  { label: "Network", kinds: ["tcp", "dns", "ssl"] },
];

export const CHECK_KINDS = KIND_GROUPS.flatMap((group) => group.kinds) as [CheckKind, ...CheckKind[]];
