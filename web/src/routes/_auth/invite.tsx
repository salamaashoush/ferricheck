import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { meQuery } from "#/api/queries";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Spinner } from "#/components/ui/spinner";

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
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-xl">
          <h1>You are invited</h1>
        </CardTitle>
        <CardDescription>Join your team on ferricheck.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {me.isPending ? (
          <Spinner className="mx-auto" />
        ) : me.isSuccess ? (
          <>
            {accept.isError && (
              <Alert variant="destructive">
                <AlertDescription>{errorMessage(accept.error)}</AlertDescription>
              </Alert>
            )}
            <p className="text-sm text-muted-foreground">Signed in as {me.data.user.email}.</p>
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
      </CardContent>
    </Card>
  );
}
