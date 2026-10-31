import { Outlet, createFileRoute } from "@tanstack/react-router";
import { SettingsShell } from "#/components/app/settings";

export const Route = createFileRoute("/_app/$org/$project/settings")({
  staticData: { crumb: "Settings" },
  component: Settings,
});

function Settings() {
  return (
    <SettingsShell>
      <Outlet />
    </SettingsShell>
  );
}
