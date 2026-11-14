import { Link } from "@tanstack/react-router";
import { CircleDot, Sparkles } from "lucide-react";
import { KindIcon, kindLabel } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";

const SUMMARY: Record<CheckKind, string> = {
  http: "Request a URL and check the response.",
  multistep: "Call APIs in order, passing values along.",
  heartbeat: "Expect a ping from a cron job or worker.",
  browser: "Run a Playwright journey in a real browser.",
  performance: "Measure Core Web Vitals against budgets.",
  accessibility: "Audit a page against WCAG with axe-core.",
  tcp: "Connect to a port and check the reply.",
  dns: "Resolve a name and check its records.",
  ssl: "Check a certificate's expiry and issuer.",
};

/** Three families of three, so the grid is always full. */
export const KIND_GROUPS: { label: string; kinds: CheckKind[] }[] = [
  { label: "APIs and jobs", kinds: ["http", "multistep", "heartbeat"] },
  { label: "Browser", kinds: ["browser", "performance", "accessibility"] },
  { label: "Network", kinds: ["tcp", "dns", "ssl"] },
];

/**
 * The first step of a new check: what kind it is, which decides every
 * field after it. Each choice is a link, so the step is in the history and
 * works before the page has loaded its scripts.
 */
export function KindPicker({ org, project }: { org: string; project: string }) {
  return (
    <div className="flex flex-col gap-10">
      <div className="grid gap-x-6 gap-y-8 lg:grid-cols-3">
        {KIND_GROUPS.map((group) => (
          <section key={group.label} aria-labelledby={`kinds-${group.label}`} className="flex flex-col gap-3">
            <h2 id={`kinds-${group.label}`} className="type-label text-muted-foreground">
              {group.label}
            </h2>
            <ul className="flex flex-col gap-2">
              {group.kinds.map((kind) => (
                <li key={kind}>
                  <Link
                    to="/$org/$project/checks/new"
                    params={{ org, project }}
                    search={{ kind }}
                    className="flex h-19 items-center gap-4 rounded-lg border bg-card px-4 transition-colors hover:border-border-strong hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                  >
                    <span
                      aria-hidden
                      className="flex size-9 shrink-0 items-center justify-center rounded-md border bg-sunken"
                    >
                      <KindIcon kind={kind} className="size-4 text-foreground" />
                    </span>
                    <span className="flex min-w-0 flex-col gap-0.5">
                      <span className="font-medium">{kindLabel(kind)}</span>
                      <span className="type-meta text-muted-foreground">{SUMMARY[kind]}</span>
                    </span>
                  </Link>
                </li>
              ))}
            </ul>
          </section>
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-3 border-t pt-6">
        <p className="text-muted-foreground">Or start a browser check from a journey instead of code:</p>
        <div className="flex gap-2">
          <Button variant="outline" asChild>
            <Link to="/$org/$project/sessions" params={{ org, project }} search={{ create: true, preset: "recording" }}>
              <CircleDot /> Record a journey
            </Link>
          </Button>
          <Button variant="outline" asChild>
            <Link to="/$org/$project/drafts" params={{ org, project }} search={{ create: true }}>
              <Sparkles /> Draft with AI
            </Link>
          </Button>
        </div>
      </div>
    </div>
  );
}
