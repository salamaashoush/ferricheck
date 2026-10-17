import { HeadContent, Scripts, createRootRouteWithContext } from "@tanstack/react-router";
import { Suspense, lazy, useEffect } from "react";
import { ThemeProvider } from "next-themes";
import type { QueryClient } from "@tanstack/react-query";
import { Toaster } from "#/components/ui/sonner";
import { TooltipProvider } from "#/components/ui/tooltip";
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

/** Marks the page interactive, so automated tests act after hydration. */
function Hydrated() {
  useEffect(() => {
    document.documentElement.dataset.hydrated = "true";
  }, []);
  return null;
}

function RootDocument({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en" suppressHydrationWarning>
      <head>
        <HeadContent />
      </head>
      <body>
        <ThemeProvider attribute="class" defaultTheme="system" enableSystem disableTransitionOnChange>
          <TooltipProvider delayDuration={300}>
            {children}
            <Hydrated />
            <Toaster richColors closeButton />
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
