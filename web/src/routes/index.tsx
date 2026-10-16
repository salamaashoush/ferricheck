import { createFileRoute, redirect } from "@tanstack/react-router";
import { meQuery } from "#/api/queries";
import { landing } from "#/lib/session";

export const Route = createFileRoute("/")({
  beforeLoad: async ({ context }) => {
    const me = await context.queryClient.ensureQueryData(meQuery).catch(() => null);
    throw redirect({ to: me ? landing(me) : "/login" });
  },
});
