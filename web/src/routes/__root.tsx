import { HeadContent, Scripts, createRootRouteWithContext } from "@tanstack/react-router";
import { Fragment, Suspense, lazy, useEffect, useSyncExternalStore } from "react";
import { ThemeProvider } from "next-themes";
import type { QueryClient } from "@tanstack/react-query";
import { Toaster } from "#/components/ui/sonner";
import { TooltipProvider } from "#/components/ui/tooltip";
import { clockChanges, rememberTimeZone } from "#/lib/clock";
import { customHost } from "#/lib/custom-host";
import appCss from "../styles.css?url";

interface RouterContext {
  queryClient: QueryClient;
}

export const Route = createRootRouteWithContext<RouterContext>()({
  head: () => ({
    meta: [
      { charSet: "utf-8" },
      { name: "viewport", content: "width=device-width, initial-scale=1" },
      { title: "ferricheck" },
      { name: "description", content: "Synthetic monitoring for websites and APIs" },
    ],
    links: [
      { rel: "stylesheet", href: appCss },
      { rel: "icon", href: "/favicon.svg", type: "image/svg+xml" },
    ],
  }),
  shellComponent: RootDocument,
});

// Loaded only in development, so production bundles carry none of it: the
// branch is dead code once `import.meta.env.DEV` is false, which keeps the
// devtools modules (and their client-only top-level code) out of the
// server bundle entirely.
const Devtools = import.meta.env.DEV
  ? lazy(async () => {
      const [{ TanStackDevtools }, { TanStackRouterDevtoolsPanel }, query] = await Promise.all([
        import("@tanstack/react-devtools"),
        import("@tanstack/react-router-devtools"),
        import("../integrations/tanstack-query/devtools"),
      ]);
      return {
        default: () => (
          <TanStackDevtools
            config={{ position: "bottom-right" }}
            plugins={[{ name: "Router", render: <TanStackRouterDevtoolsPanel /> }, query.default]}
          />
        ),
      };
    })
  : () => null;

function RootDocument({ children }: { children: React.ReactNode }) {
  // A changed clock preference renders every time again, on the new clock.
  const clock = useSyncExternalStore(clockChanges.subscribe, clockChanges.current, clockChanges.server);
  useEffect(rememberTimeZone, []);
  return (
    <html lang="en" suppressHydrationWarning data-status-host={customHost()}>
      <head>
        <HeadContent />
      </head>
      <body>
        <ThemeProvider attribute="class" defaultTheme="system" enableSystem disableTransitionOnChange>
          <TooltipProvider delayDuration={300}>
            <Fragment key={clock}>{children}</Fragment>
            <Toaster richColors closeButton position="bottom-right" />
          </TooltipProvider>
        </ThemeProvider>
        <Suspense>
          <Devtools />
        </Suspense>
        <Scripts />
      </body>
    </html>
  );
}
