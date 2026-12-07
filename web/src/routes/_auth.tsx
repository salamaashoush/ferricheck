import { Outlet, createFileRoute } from "@tanstack/react-router";
import { AuthFrame } from "#/components/app/auth-frame";
import { Chrome } from "#/components/app/chrome";
import { serverMetaQueryOptions } from "#/api/queries";

export const Route = createFileRoute("/_auth")({
  beforeLoad: async ({ context }) => {
    await context.queryClient.ensureQueryData(serverMetaQueryOptions);
  },
  component: AuthLayout,
});

function AuthLayout() {
  return (
    <Chrome>
      <AuthLayoutPage />
    </Chrome>
  );
}

function AuthLayoutPage() {
  return (
    <AuthFrame showcase>
      <Outlet />
    </AuthFrame>
  );
}
