import { Outlet, createFileRoute } from "@tanstack/react-router";
import { CardGuard } from "#/components/app/settings";

export const Route = createFileRoute("/_app/$org/$project/tunnels")({
  staticData: { crumb: "Tunnels", section: "tunnels" },
  component: Tunnels,
});

function Tunnels() {
  return (
    <CardGuard>
      <Outlet />
    </CardGuard>
  );
}
