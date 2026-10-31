import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import {
  channelsQuery,
  escalationPoliciesQuery,
  orgQuery,
  projectsQuery,
  reachableChecksQuery,
  routesQuery,
} from "#/api/queries";
import { RoutesCard, routeInProject, routeOrganizationWide } from "#/components/app/alert-routes";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/settings/alerts")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(routesQuery(params.org)),
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(escalationPoliciesQuery(params.org)),
      context.queryClient.ensureQueryData(reachableChecksQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  staticData: { crumb: "Routes" },
  head: () => ({ meta: [{ title: "Routes · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Routes,
});

function Routes() {
  const { org, project: slug } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: routes } = useSuspenseQuery(routesQuery(org));
  const { data: channels } = useSuspenseQuery(channelsQuery(org));
  const { data: policies } = useSuspenseQuery(escalationPoliciesQuery(org));
  const { data: checks } = useSuspenseQuery(reachableChecksQuery(org));
  const project = projects.find((p) => p.slug === slug);
  if (!project) return null;
  const editable = organization.can.includes("alerts.edit");
  const settings = (
    <Link to="/$org/settings/alerts" params={{ org }} className="text-link hover:underline">
      organization settings
    </Link>
  );
  return (
    <>
      <PageHeader
        title="Routes"
        description={`Where ${project.name}'s incidents are announced: to a channel, or to an escalation policy that pages someone.`}
      />
      <RoutesCard
        org={org}
        project={project}
        routes={routes.filter((route) => routeInProject(route, project, checks))}
        channels={channels}
        policies={policies}
        title={`${project.name}'s routes`}
        description="Routes for every check in the project, or for one of them."
        editable={editable}
        hint={
          editable ? (
            <>Channels and escalation policies are set up in {settings}.</>
          ) : (
            "Only members of the organization can change routes."
          )
        }
        empty={
          <EmptyState
            variant="inline"
            title="No routes of its own."
            description="Its incidents go only where the organization's routes send them."
          />
        }
      />
      <RoutesCard
        org={org}
        routes={routes.filter(routeOrganizationWide)}
        channels={channels}
        policies={policies}
        title={`From ${organization.name}`}
        description="Routes for every project's checks, which cover this project's too."
        editable={false}
        hint={<>Read-only here. Change them in {settings}.</>}
        empty={<EmptyState variant="inline" title="None." description="No route covers every project." />}
      />
    </>
  );
}
