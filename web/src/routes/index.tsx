import { createFileRoute, redirect } from "@tanstack/react-router";
import { meQuery } from "#/api/queries";
import { landing } from "#/lib/session";

/**
 * Signed-in users go to their default organization; signed-out visitors go to
 * sign-in. The public marketing site lives in its own standalone `site/` app.
 */
export const Route = createFileRoute("/")({
  beforeLoad: async ({ context }) => {
    const me = await context.queryClient.ensureQueryData(meQuery).catch(() => null);
    throw redirect({ to: me ? landing(me) : "/login" });
  },
});
