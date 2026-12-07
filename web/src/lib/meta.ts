import { useQuery } from "@tanstack/react-query";
import { DEFAULT_SERVER_META, serverMetaQueryOptions, type ServerMeta } from "#/api/queries";

export { DEFAULT_SERVER_META, serverMetaQueryOptions, type ServerMeta };

export function useServerMeta(): ServerMeta {
  const { data } = useQuery(serverMetaQueryOptions);
  return data ?? DEFAULT_SERVER_META;
}
