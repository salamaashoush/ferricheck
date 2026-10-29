import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { meQuery } from "#/api/queries";
import { InlineAlert } from "#/components/app/inline-alert";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";

import { AuthHeader } from "#/components/app/auth-header";

export const Route = createFileRoute("/_auth/invite")({
  validateSearch: z.object({ token: z.string().default("") }),
  head: () => ({ meta: [{ title: "Join an organization · ferricheck" }] }),
  component: Invite,
});

function Invite() {
  const { token } = Route.useSearch();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const me = useQuery({ ...meQuery, retry: false });
  const accept = useMutation({
    mutationFn: () => unwrap(api.POST("/api/v1/invitations/accept", { body: { token } })),
    onSuccess: async (org) => {
      await queryClient.invalidateQueries({ queryKey: meQuery.queryKey });
      await navigate({ to: "/$org", params: { org: org.slug } });
    },
  });
  if (!token) {
    return (
      <div className="flex flex-col gap-6">
        <AuthHeader
          title="This invitation link is incomplete"
          description="The link has lost the part that says which invitation it is."
        />
        <InlineAlert tone="warn" title="Open the link from the email again">
          Copy the whole address from the invitation email, or ask whoever invited you to send a new one.
        </InlineAlert>
        <Button variant="outline" asChild>
          <Link to="/login">Go to sign in</Link>
        </Button>
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-6">
      <AuthHeader title="You are invited" description="Join your team on ferricheck." />
      <div className="flex flex-col gap-3">
        {me.isPending ? (
          <Spinner className="mx-auto" />
        ) : me.isSuccess ? (
          <>
            {accept.isError && (
              <InlineAlert tone="bad" title="Couldn't accept the invitation">
                {errorMessage(accept.error)}
              </InlineAlert>
            )}
            <p className="text-muted-foreground">Signed in as {me.data.user.email}.</p>
            <Button onClick={() => accept.mutate()} disabled={accept.isPending}>
              {accept.isPending && <Spinner />}
              Accept invitation
            </Button>
          </>
        ) : (
          <>
            <Button asChild>
              <Link to="/signup" search={{ invitation: token }}>
                Create an account
              </Link>
            </Button>
            <Button variant="outline" asChild>
              <Link to="/login" search={{ redirect: `/invite?token=${encodeURIComponent(token)}` }}>
                I already have an account
              </Link>
            </Button>
          </>
        )}
      </div>
    </div>
  );
}
