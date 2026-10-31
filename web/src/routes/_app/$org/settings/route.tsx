import { Outlet, createFileRoute } from "@tanstack/react-router";
import { SettingsLayout } from "#/components/app/settings";
import { SettingsMenu } from "#/components/app/settings-nav";

export const Route = createFileRoute("/_app/$org/settings")({
  staticData: { crumb: "Settings", section: "settings" },
  component: Settings,
});

function Settings() {
  const { org } = Route.useParams();
  return (
    <SettingsLayout menu={<SettingsMenu kind="organization" org={org} />}>
      <Outlet />
    </SettingsLayout>
  );
}
