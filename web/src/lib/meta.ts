import { queryOptions, useQuery } from "@tanstack/react-query";
import { createIsomorphicFn } from "@tanstack/react-start";
import { requireApiTarget } from "#/server/api-target";

export interface ServerMeta {
  version: string;
  edition: "self_hosted" | "cloud";
  billing: boolean;
  plans: boolean;
  signup: "open" | "invite";
  needsSetup: boolean;
  email: boolean;
  ai: boolean;
  phonePaging: boolean;
}

export const DEFAULT_SERVER_META: ServerMeta = {
  version: "",
  edition: "self_hosted",
  billing: false,
  plans: false,
  signup: "open",
  needsSetup: false,
  email: true,
  ai: false,
  phonePaging: false,
};

const apiOrigin = createIsomorphicFn()
  .server(() => requireApiTarget())
  .client(() => "");

async function fetchServerMeta(): Promise<ServerMeta> {
  try {
    const response = await fetch(`${apiOrigin()}/api/v1/meta`, {
      headers: { accept: "application/json" },
    });
    if (!response.ok) return DEFAULT_SERVER_META;
    const raw = (await response.json()) as Partial<ServerMeta>;
    return {
      version: typeof raw.version === "string" ? raw.version : DEFAULT_SERVER_META.version,
      edition: raw.edition === "cloud" ? "cloud" : "self_hosted",
      billing: Boolean(raw.billing),
      plans: Boolean(raw.plans),
      signup: raw.signup === "invite" ? "invite" : "open",
      needsSetup: Boolean(raw.needsSetup),
      email: typeof raw.email === "boolean" ? raw.email : DEFAULT_SERVER_META.email,
      ai: Boolean(raw.ai),
      phonePaging: Boolean(raw.phonePaging),
    };
  } catch {
    return DEFAULT_SERVER_META;
  }
}

export const serverMetaQueryOptions = queryOptions({
  queryKey: ["server", "meta"] as const,
  queryFn: fetchServerMeta,
  staleTime: Infinity,
  retry: false,
});

export function useServerMeta(): ServerMeta {
  const { data } = useQuery(serverMetaQueryOptions);
  return data ?? DEFAULT_SERVER_META;
}
