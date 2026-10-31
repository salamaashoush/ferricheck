import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { ScrollText } from "lucide-react";
import { projectsQuery } from "#/api/queries";
import { AuditLog, auditSearch } from "#/components/app/audit-log";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/settings/audit")({
  validateSearch: auditSearch,
  staticData: { crumb: "Audit log" },
  head: () => ({ meta: [{ title: "Audit log · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Audit,
});

function Audit() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const current = projects.find((p) => p.slug === project);
  if (!current?.can.includes("audit.read")) {
    return (
      <>
        <PageHeader title="Audit log" description="Who changed what in the project, newest first." />
        <SettingsCard
          title="Only the project's admins read its log"
          list={<EmptyState icon={ScrollText} title="Nothing to show you" description="Ask an admin of the project." />}
        />
      </>
    );
  }
  return (
    <AuditLog
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(search) => void navigate({ search, replace: true })}
      description={
        <>
          Who changed what in {current.name}, and how they signed in, newest first: the organization's log, its entries
          about this project.{" "}
          <Link to="/$org/settings/audit" params={{ org }} className="text-link hover:underline">
            The whole log
          </Link>{" "}
          is in organization settings.
        </>
      }
    />
  );
}
