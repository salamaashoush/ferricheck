import type { Schemas } from "#/api/client";

type CheckKind = Schemas["CheckKind"];

/** Three families of three, so the grid is always full. */
export const KIND_GROUPS: { label: string; kinds: CheckKind[] }[] = [
  { label: "APIs and jobs", kinds: ["http", "multistep", "heartbeat"] },
  { label: "Browser", kinds: ["browser", "performance", "accessibility"] },
  { label: "Network", kinds: ["tcp", "dns", "ssl"] },
];

export const CHECK_KINDS = KIND_GROUPS.flatMap((group) => group.kinds) as [CheckKind, ...CheckKind[]];
