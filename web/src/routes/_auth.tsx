import { Outlet, createFileRoute } from "@tanstack/react-router";
import { AuthShowcase } from "#/components/app/auth-showcase";
import { Brand } from "#/components/app/brand";

export const Route = createFileRoute("/_auth")({ component: AuthLayout });

function AuthLayout() {
  return (
    <div className="grid min-h-svh lg:grid-cols-2">
      <div className="flex flex-col gap-4 p-6 md:p-10">
        <Brand className="text-lg" />
        <main className="flex flex-1 items-center justify-center py-8">
          <div className="w-full max-w-sm">
            <Outlet />
          </div>
        </main>
      </div>
      <AuthShowcase />
    </div>
  );
}
