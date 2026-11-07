import { Outlet, createFileRoute } from "@tanstack/react-router";
import { AuthFrame } from "#/components/app/auth-frame";

export const Route = createFileRoute("/_auth")({ component: AuthLayout });

function AuthLayout() {
  return (
    <AuthFrame showcase>
      <Outlet />
    </AuthFrame>
  );
}
