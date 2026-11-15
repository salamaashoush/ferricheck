import { Outlet, createFileRoute } from "@tanstack/react-router";
import { AuthFrame } from "#/components/app/auth-frame";
import { Chrome } from "#/components/app/chrome";

export const Route = createFileRoute("/_auth")({ component: AuthLayout });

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
