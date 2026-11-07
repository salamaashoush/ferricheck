import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { ApiError, api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { meQuery } from "#/api/queries";
import { InlineAlert } from "#/components/app/inline-alert";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { day } from "#/lib/format";

import { AuthHeader } from "#/components/app/auth-header";

type Preview = Schemas["InvitationPreview"];

export const Route = createFileRoute("/_auth/invite")({
  validateSearch: z.object({ token: z.string().default("") }),
  head: () => ({ meta: [{ title: "Join an organization · ferricheck" }] }),
  component: Invite,
});

function SignIn() {
  return (
    <Button variant="outline" asChild>
      <Link to="/login">Go to sign in</Link>
    </Button>
  );
}

function role(preview: Preview) {
  return `${/^[aeiou]/.test(preview.role) ? "an" : "a"} ${preview.role}`;
}

function Invite() {
  const { token } = Route.useSearch();
  const lookup = useQuery({
    queryKey: ["invitation", token],
    queryFn: () => unwrap(api.GET("/api/v1/invitations/lookup", { params: { query: { token } } })),
    enabled: Boolean(token),
    retry: false,
    staleTime: Infinity,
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
        <SignIn />
      </div>
    );
  }
  if (lookup.isPending) {
    return (
      <div className="flex flex-col gap-6">
        <AuthHeader title="You are invited" description="Looking the invitation up…" />
        <Spinner className="size-6" />
      </div>
    );
  }
  if (lookup.isError) {
    const unknown = lookup.error instanceof ApiError && lookup.error.status === 404;
    return (
      <div className="flex flex-col gap-6">
        <AuthHeader
          title={unknown ? "This invitation link does not work" : "The invitation could not be looked up"}
          description={
            unknown
              ? "It may have been mistyped, or the invitation was withdrawn."
              : "The link may still be good; the server did not answer."
          }
        />
        <InlineAlert
          tone={unknown ? "warn" : "bad"}
          title={unknown ? "Ask whoever invited you to send a new one" : "Try the link again shortly"}
        >
          {unknown ? "A new invitation arrives as a new email with its own link." : errorMessage(lookup.error)}
        </InlineAlert>
        <SignIn />
      </div>
    );
  }
  const preview = lookup.data;
  const from = preview.inviter ?? "Someone";
  if (preview.state === "expired") {
    return (
      <div className="flex flex-col gap-6">
        <AuthHeader
          title="This invitation has expired"
          description={`${from} invited you to join ${preview.organization} as ${role(preview)}. The invitation ran out on ${day(preview.expiresAt)}.`}
        />
        <InlineAlert tone="warn" title={`Ask ${preview.inviter ?? "whoever invited you"} to send a new one`}>
          A new invitation arrives as a new email with its own link.
        </InlineAlert>
        <SignIn />
      </div>
    );
  }
  if (preview.state === "accepted") {
    return (
      <div className="flex flex-col gap-6">
        <AuthHeader
          title="This invitation has been used"
          description={`It was accepted, so sign in to ${preview.organization} with the account that accepted it.`}
        />
        <SignIn />
      </div>
    );
  }
  return <Pending token={token} preview={preview} from={from} />;
}

function Pending({ token, preview, from }: { token: string; preview: Preview; from: string }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const me = useQuery({ ...meQuery, retry: false });
  const accept = useMutation({
    mutationFn: () => unwrap(api.POST("/api/v1/invitations/accept", { body: { token } })),
    onSuccess: async (org) => {
      // Fetched, not just marked stale: the next route checks the person's
      // organizations from the cache, which must hold the new one.
      await queryClient.fetchQuery({ ...meQuery, staleTime: 0 });
      // An invitation to one project is an invitation to that project.
      const [project] = preview.projects;
      await navigate(
        preview.projects.length === 1 && project
          ? { to: "/$org/$project", params: { org: org.slug, project: project.slug } }
          : { to: "/$org", params: { org: org.slug } },
      );
    },
  });
  const signOut = useMutation({
    mutationFn: () => unwrap(api.POST("/api/v1/auth/logout")),
    onSuccess: async () => {
      accept.reset();
      await queryClient.resetQueries({ queryKey: meQuery.queryKey });
    },
  });
  // The server accepts an invitation only from the account with the address it was sent to.
  const elsewhere = accept.error instanceof ApiError && accept.error.status === 403;
  return (
    <div className="flex flex-col gap-6">
      <AuthHeader
        title={`Join ${preview.organization}`}
        description={`${from} invited you to join as ${role(preview)}. The invitation is open until ${day(preview.expiresAt)}.`}
      />
      <div className="flex flex-col gap-3">
        {me.isPending ? (
          <Spinner className="mx-auto" />
        ) : me.isSuccess ? (
          <>
            {elsewhere ? (
              <InlineAlert tone="warn" title="This invitation is for another address">
                {from} sent it to an address other than {me.data.user.email}. Sign out, then sign in or create an
                account with the address the invitation reached.
              </InlineAlert>
            ) : (
              accept.isError && (
                <InlineAlert tone="bad" title="Couldn't accept the invitation">
                  {errorMessage(accept.error)}
                </InlineAlert>
              )
            )}
            <p className="text-muted-foreground">Signed in as {me.data.user.email}.</p>
            {elsewhere ? (
              <Button variant="outline" onClick={() => signOut.mutate()} disabled={signOut.isPending}>
                {signOut.isPending && <Spinner />}
                Sign out
              </Button>
            ) : (
              <Button onClick={() => accept.mutate()} disabled={accept.isPending}>
                {accept.isPending && <Spinner />}
                Accept invitation
              </Button>
            )}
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
