import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { CircleCheck, CircleX } from "lucide-react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { Spinner } from "#/components/ui/spinner";

import { AuthHeader } from "#/components/app/auth-header";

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
    <div className="flex flex-col gap-6">
      <AuthHeader title="Confirm your email" />
      <div className="flex flex-col items-start gap-3">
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
      </div>
    </div>
  );
}
