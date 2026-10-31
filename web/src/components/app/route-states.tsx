import { Link, useParams, useRouter } from "@tanstack/react-router";
import type { ErrorComponentProps } from "@tanstack/react-router";
import { CircleAlert, SearchX, ShieldAlert } from "lucide-react";
import { ApiError, sentence } from "#/api/client";
import { EmptyState } from "#/components/app/empty-state";
import { Hydrated } from "#/components/app/hydrated";
import { Button } from "#/components/ui/button";

export function NotFound() {
  return (
    <div className="flex min-h-[60svh] items-center justify-center p-6">
      {/* A page that is only this state has no header to mark it hydrated. */}
      <Hydrated />
      <EmptyState
        icon={SearchX}
        title="Nothing here"
        description="The page does not exist, or you do not have access to it."
        action={
          <Button asChild>
            <Link to="/">Go to overview</Link>
          </Button>
        }
      />
    </div>
  );
}

/** What a failed loader or render shows instead of a blank page. */
/** An organization that requires a second factor the account does not have. */
function MfaRequired() {
  const params = useParams({ strict: false });
  return (
    <div className="flex min-h-[60svh] items-center justify-center p-6">
      {/* A page that is only this state has no header to mark it hydrated. */}
      <Hydrated />
      <EmptyState
        icon={ShieldAlert}
        title="Two-factor authentication required"
        description="This organization requires a second factor. Set up an authenticator app on your account to continue."
        action={
          params.org ? (
            <Button asChild>
              <Link to="/$org/account" params={{ org: params.org }} hash="two-factor">
                Set up two-factor authentication
              </Link>
            </Button>
          ) : undefined
        }
      />
    </div>
  );
}

export function RouteError({ error, reset }: ErrorComponentProps) {
  const router = useRouter();
  if (error instanceof ApiError && error.status === 404) return <NotFound />;
  // After server rendering the error is a plain Error carrying only the message.
  if (
    (error instanceof ApiError && error.code === "mfa_required") ||
    /requires two-factor authentication/i.test(error instanceof Error ? error.message : "")
  )
    return <MfaRequired />;
  // After server rendering the error arrives as a plain Error, so the
  // gateway case is recognised by its message too.
  const unreachable =
    (error instanceof ApiError && error.status >= 502 && error.status <= 504) ||
    /bad gateway|service unavailable|gateway timeout|fetch failed/i.test(
      error instanceof Error ? error.message : String(error),
    );
  const message = unreachable
    ? "ferricheck's server is not answering. It may be restarting; try again in a moment."
    : error instanceof ApiError
      ? sentence(error.message)
      : "Something went wrong while showing this page.";
  return (
    <div className="flex min-h-[60svh] items-center justify-center p-6">
      {/* A page that is only this state has no header to mark it hydrated. */}
      <Hydrated />
      <EmptyState
        icon={CircleAlert}
        title={unreachable ? "Can't reach ferricheck" : "This page failed to load"}
        description={
          <>
            {message}
            {error instanceof ApiError && error.code && (
              <span className="mt-1 block font-mono type-meta text-faint">{error.code}</span>
            )}
          </>
        }
        action={
          <Button
            variant="outline"
            onClick={() => {
              reset();
              void router.invalidate();
            }}
          >
            Try again
          </Button>
        }
      />
    </div>
  );
}
