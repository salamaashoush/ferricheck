import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { CircleCheck } from "lucide-react";
import { z } from "zod";
import { api, errorMessage, unwrap } from "#/api/client";
import { Spinner } from "#/components/ui/spinner";

import { AuthHeader } from "#/components/app/auth-header";
import { InlineAlert } from "#/components/app/inline-alert";

/** Server messages are clauses; a message shown on its own reads as a sentence. */
function sentence(text: string) {
  const trimmed = text.trim();
  return `${trimmed.charAt(0).toUpperCase()}${trimmed.slice(1)}${/[.!?]$/.test(trimmed) ? "" : "."}`;
}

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
            <CircleCheck className="size-8 text-ok-foreground" aria-hidden />
            <p>Your email is confirmed.</p>
            <Link to="/" className="font-medium text-link hover:underline">
              Go to your checks
            </Link>
          </>
        )}
        {verify.isError && (
          <InlineAlert
            tone="bad"
            title="Couldn't confirm your email"
            className="w-full"
            action={
              <Link to="/login" className="font-medium text-link hover:underline">
                Sign in to send a new link
              </Link>
            }
          >
            {sentence(errorMessage(verify.error))}
          </InlineAlert>
        )}
      </div>
    </div>
  );
}
