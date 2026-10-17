import { Outlet, createFileRoute } from "@tanstack/react-router";
import { SettingsLayout } from "#/components/app/settings-nav";

export const Route = createFileRoute("/_app/$org/settings")({
  staticData: { crumb: "Settings" },
  component: Settings,
});

function Settings() {
  const { org } = Route.useParams();
  return (
    <SettingsLayout org={org}>
      <Outlet />
    </SettingsLayout>
  );
}
