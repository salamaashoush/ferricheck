import { Suspense, lazy, useEffect, useState } from "react";
import type { ReactNode } from "react";
import { TooltipProvider } from "#/components/ui/tooltip";

const Toaster = lazy(() =>
  import("#/components/ui/sonner").then(({ Toaster: SonnerToaster }) => ({
    default: () => <SonnerToaster richColors closeButton position="bottom-right" />,
  })),
);

/**
 * The toast container, fetched once the page is interactive rather than
 * with it. sonner replays the toasts still showing when a container
 * subscribes, so one raised before this loads appears when it does.
 */
function Toasts() {
  const [ready, setReady] = useState(false);
  useEffect(() => setReady(true), []);
  return ready ? (
    <Suspense fallback={null}>
      <Toaster />
    </Suspense>
  ) : null;
}

/** The provider the tooltips of `children` share. */
export function Tooltips({ children }: { children: ReactNode }) {
  return <TooltipProvider delayDuration={300}>{children}</TooltipProvider>;
}

/** Tooltips' provider and a toast container, for pages that raise toasts. */
export function Chrome({ children }: { children: ReactNode }) {
  return (
    <TooltipProvider delayDuration={300}>
      {children}
      <Toasts />
    </TooltipProvider>
  );
}
