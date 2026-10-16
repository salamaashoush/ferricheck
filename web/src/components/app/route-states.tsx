import { Link, useRouter } from "@tanstack/react-router";
import type { ErrorComponentProps } from "@tanstack/react-router";
import { CircleAlert, SearchX } from "lucide-react";
import { ApiError } from "#/api/client";
import { Button } from "#/components/ui/button";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "#/components/ui/empty";

export function NotFound() {
  return (
    <div className="flex min-h-[60svh] items-center justify-center p-6">
      <Empty>
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <SearchX />
          </EmptyMedia>
          <EmptyTitle>Nothing here</EmptyTitle>
          <EmptyDescription>The page does not exist, or you do not have access to it.</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button asChild>
            <Link to="/">Go home</Link>
          </Button>
        </EmptyContent>
      </Empty>
    </div>
  );
}

/** What a failed loader or render shows instead of a blank page. */
export function RouteError({ error, reset }: ErrorComponentProps) {
  const router = useRouter();
  if (error instanceof ApiError && error.status === 404) return <NotFound />;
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
      ? error.message
      : "Something went wrong while showing this page.";
  return (
    <div className="flex min-h-[60svh] items-center justify-center p-6">
      <Empty>
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <CircleAlert />
          </EmptyMedia>
          <EmptyTitle>{unreachable ? "Can't reach ferricheck" : "This page failed to load"}</EmptyTitle>
          <EmptyDescription>{message}</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button
            onClick={() => {
              reset();
              void router.invalidate();
            }}
          >
            Try again
          </Button>
        </EmptyContent>
      </Empty>
    </div>
  );
}
