import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { AuditLog, auditSearch } from "#/components/app/audit-log";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/settings/audit")({
  validateSearch: auditSearch,
  staticData: { crumb: "Audit log" },
  head: () => ({ meta: [{ title: "Audit log · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Audit,
});

function Audit() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <AuditLog
      org={org}
      search={Route.useSearch()}
      onSearch={(search) => void navigate({ search, replace: true })}
      description={
        <>
          Who changed what, and how they signed in, newest first. Retention is set under{" "}
          <Link to="/$org/settings/data" params={{ org }} className="text-link hover:underline">
            Data
          </Link>
          .
        </>
      }
    />
  );
}
