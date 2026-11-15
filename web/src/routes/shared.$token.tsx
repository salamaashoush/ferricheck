import { createFileRoute } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { Link2Off } from "lucide-react";
import { sharedQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { SharedPage } from "#/components/app/shared";
import { PageSkeleton } from "#/components/app/skeletons";
import { Chrome } from "#/components/app/chrome";

// Rendered in the browser alone: opening the link sets the cookie the
// object's routes are read with, which a server render would not carry.
export const Route = createFileRoute("/shared/$token")({
  ssr: false,
  head: () => ({ meta: [{ title: "Shared from ferricheck" }, { name: "robots", content: "noindex" }] }),
  component: Shared,
});

function Shared() {
  return (
    <Chrome>
      <SharedView />
    </Chrome>
  );
}

function SharedView() {
  const { token } = Route.useParams();
  const shared = useQuery(sharedQuery(token));
  if (shared.isPending) return <PageSkeleton template="detail" />;
  if (!shared.data)
    return (
      <div className="mx-auto flex min-h-svh max-w-[720px] items-center px-4">
        <EmptyState
          icon={Link2Off}
          title="This link does not open"
          description="It expired, was revoked, or was never a link. Ask whoever shared it for a new one."
        />
      </div>
    );
  return <SharedPage shared={shared.data} />;
}
