import type { ReactNode } from "react";
import { cn } from "cn";
import { AuthShowcase } from "#/components/app/auth-showcase";
import { Brand } from "#/components/app/brand";

/**
 * The frame of the pages before the app: sign-in, sign-up and invitations
 * with the showcase beside them, onboarding and an agent's consent without
 * it. The form column is a short form's width, top-aligned at 14vh so short
 * forms do not float.
 */
export function AuthFrame({
  children,
  showcase = false,
  wide = false,
}: {
  children: ReactNode;
  showcase?: boolean;
  /** A consent screen's scopes, which need more than a short form's width. */
  wide?: boolean;
}) {
  return (
    <div className={cn("grid min-h-svh", showcase && "lg:grid-cols-2")}>
      <div className="flex flex-col gap-4 p-6 md:p-10">
        <Brand className="text-lg" />
        <main className="flex flex-1 justify-center py-8 md:pt-[14vh]">
          <div className={cn("flex w-full flex-col gap-6", wide ? "max-w-lg" : "max-w-sm")}>{children}</div>
        </main>
      </div>
      {showcase && <AuthShowcase />}
    </div>
  );
}
