import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { CircleCheck, CircleX } from "lucide-react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { Card, CardContent, CardHeader, CardTitle } from "#/components/ui/card";
import { Spinner } from "#/components/ui/spinner";

export const Route = createFileRoute("/_auth/verify-email")({
  validateSearch: z.object({ token: z.string().default("") }),
  head: () => ({ meta: [{ title: "Confirm your email · ferricheck" }] }),
  component: VerifyEmail,
});

function VerifyEmail() {
  const { token } = Route.useSearch();
  const verify = useQuery({
    queryKey: ["verify-email", token],
    queryFn: () => unwrap(api.POST("/api/v1/auth/verify-email", { body: { token } })).then(() => true),
    retry: false,
    staleTime: Infinity,
  });
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-xl">
          <h1>Confirm your email</h1>
        </CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col items-center gap-3 py-6 text-center">
        {verify.isPending && <Spinner className="size-6" />}
        {verify.isSuccess && (
          <>
            <CircleCheck className="size-8 text-success" />
            <p>Your email is confirmed.</p>
            <Link to="/" className="underline underline-offset-4">
              Continue
            </Link>
          </>
        )}
        {verify.isError && (
          <>
            <CircleX className="size-8 text-destructive" />
            <p>{errorMessage(verify.error)}</p>
            <Link to="/login" className="underline underline-offset-4">
              Sign in to send a new link
            </Link>
          </>
        )}
      </CardContent>
    </Card>
  );
}
