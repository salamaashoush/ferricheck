import { Outlet, createFileRoute } from "@tanstack/react-router";
import { orgQuery, projectsQuery } from "#/api/queries";
import { cookie, lastOrganization } from "#/lib/session";
import { titleOf } from "#/lib/trail";
import { SettingsLayout } from "#/components/app/settings";
import { AccountMenu } from "#/components/app/settings-nav";
import { AppShell } from "#/components/app/shell";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/account")({
  staticData: { crumb: "Account" },
  // The account belongs to the person, not to an organization; it opens in
  // the frame of the organization they had open last, so the sidebar and
  // the project switcher lead back.
  beforeLoad: ({ context }) => ({
    shellOrg: lastOrganization(context.me),
    sidebarOpen: cookie("sidebar_state") !== "false",
  }),
  loader: ({ context }) =>
    context.shellOrg
      ? Promise.all([
          context.queryClient.ensureQueryData(orgQuery(context.shellOrg)),
          context.queryClient.ensureQueryData(projectsQuery(context.shellOrg)),
        ])
      : undefined,
  head: ({ matches }) => ({ meta: [{ title: titleOf(matches) }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Account,
});

function Account() {
  const { me, shellOrg, sidebarOpen } = Route.useRouteContext();
  const page = (
    <SettingsLayout menu={<AccountMenu />}>
      <Outlet />
    </SettingsLayout>
  );
  if (!shellOrg) return page;
  return (
    <AppShell me={me} org={shellOrg} sidebarOpen={sidebarOpen}>
      {page}
    </AppShell>
  );
}
