import { Outlet, createFileRoute, redirect } from "@tanstack/react-router";
import { ApiError } from "#/api/client";
import { meQuery, serverMetaQueryOptions } from "#/api/queries";
import { ConnectAgentProvider } from "#/components/app/connect-agent";
import { Chrome } from "#/components/app/chrome";
import { UrlProbeProvider } from "#/components/app/url-probe";

export const Route = createFileRoute("/_app")({
  beforeLoad: async ({ context, location }) => {
    try {
      const [me] = await Promise.all([
        context.queryClient.ensureQueryData(meQuery),
        context.queryClient.ensureQueryData(serverMetaQueryOptions),
      ]);
      return { me };
    } catch (error) {
      if (error instanceof ApiError && error.status === 401) {
        throw redirect({ to: "/login", search: { redirect: location.href } });
      }
      throw error;
    }
  },
  component: App,
});

function App() {
  return (
    <Chrome>
      <AppPage />
    </Chrome>
  );
}

function AppPage() {
  return (
    <ConnectAgentProvider>
      <UrlProbeProvider>
        <Outlet />
      </UrlProbeProvider>
    </ConnectAgentProvider>
  );
}
