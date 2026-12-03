import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { networkQuery, orgQuery } from "#/api/queries";
import { DocsLink } from "#/components/app/docs-link";
import { InlineAlert } from "#/components/app/inline-alert";
import { NetworkAllowlist } from "#/components/app/network-allowlist";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { useServerMeta } from "#/lib/meta";

export const Route = createFileRoute("/_app/$org/settings/network")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(networkQuery(params.org)),
  staticData: { crumb: "Network" },
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Network,
});

function Network() {
  const { org } = Route.useParams();
  const { data: settings } = useSuspenseQuery(networkQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const meta = useServerMeta();
  return (
    <>
      <PageHeader
        title="Network"
        description={
          <>
            Admit members, keys and agents only from your own networks. Runners, tunnels, status pages and webhooks work
            from anywhere. <DocsLink to="/docs/administer/network-allowlist">What the list covers</DocsLink>
          </>
        }
      />
      {meta.plans && settings.maxEntries === 0 ? (
        <InlineAlert title="The network allowlist comes with the Enterprise plan.">
          Your organization admits members, keys and agents from every address.
        </InlineAlert>
      ) : (
        <NetworkAllowlist org={org} settings={settings} owner={organization.role === "owner"} />
      )}
    </>
  );
}
