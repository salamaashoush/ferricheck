import { Outlet, createFileRoute } from "@tanstack/react-router";
import { SettingsLayout } from "#/components/app/settings";
import { SettingsMenu } from "#/components/app/settings-nav";

export const Route = createFileRoute("/_app/$org/$project/settings")({
  staticData: { crumb: "Settings", section: "settings" },
  component: Settings,
});

function Settings() {
  const { org, project } = Route.useParams();
  return (
    <SettingsLayout menu={<SettingsMenu kind="project" org={org} project={project} />}>
      <Outlet />
    </SettingsLayout>
  );
}
