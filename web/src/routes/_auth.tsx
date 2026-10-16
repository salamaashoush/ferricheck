import { Outlet, createFileRoute } from "@tanstack/react-router";
import { Brand } from "#/components/app/brand";

export const Route = createFileRoute("/_auth")({ component: AuthLayout });

function AuthLayout() {
  return (
    <div className="flex min-h-svh flex-col items-center justify-center gap-6 bg-muted/40 p-6">
      <Brand className="text-lg" />
      <div className="w-full max-w-sm">
        <Outlet />
      </div>
    </div>
  );
}
