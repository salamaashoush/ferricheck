import { Link } from "@tanstack/react-router";
import { ArrowRight, CircleDot, Sparkles } from "lucide-react";
import { useEffect } from "react";
import { CHECK_TEMPLATES, clearStagedCheckTemplate, stageCheckTemplate } from "#/components/app/check-form/values";
import { KindIcon, kindLabel } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { KIND_GROUPS } from "#/lib/check-kinds";

const SUMMARY: Record<CheckKind, string> = {
  http: "Request a URL and check the response.",
  multistep: "Call APIs in order, passing values along.",
  heartbeat: "Expect a ping from a cron job or worker.",
  browser: "Run a Playwright journey in a real browser.",
  performance: "Measure Core Web Vitals against budgets.",
  accessibility: "Audit a page against WCAG with axe-core.",
  audit: "Run Lighthouse performance, SEO, a11y, and security audits.",
  heap: "Detect V8 heap growth and detached DOM memory leaks.",
  mcp: "Check a Streamable-HTTP MCP server, schema drift, and tool calls.",
  llm: "Stream an LLM endpoint to measure TTFT, throughput, and schema.",
  webmcp: "Verify a page's WebMCP tool contract and annotations in Chromium.",
  tcp: "Connect to a port and check the reply.",
  dns: "Resolve a name and check its records.",
  ssl: "Check a certificate's expiry and issuer.",
};

/**
 * The first step of a new check: what kind it is, which decides every
 * field after it. Each choice is a link, so the step is in the history and
 * works before the page has loaded its scripts.
 */
export function KindPicker({ org, project }: { org: string; project: string }) {
  useEffect(() => {
    clearStagedCheckTemplate();
  }, []);

  return (
    <div className="flex flex-col gap-10">
      <div className="grid gap-x-6 gap-y-8 lg:grid-cols-2 xl:grid-cols-4">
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
                    onClick={() => clearStagedCheckTemplate()}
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

      <section aria-labelledby="starter-templates-heading" className="flex flex-col gap-4 border-t pt-8">
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <div>
            <h2 id="starter-templates-heading" className="type-heading">
              Starter templates
            </h2>
            <p className="type-meta text-muted-foreground">
              One-click production setups that pre-fill assertions, budgets, and scripts.
            </p>
          </div>
        </div>
        <ul className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
          {CHECK_TEMPLATES.map((template) => (
            <li key={template.id}>
              <Link
                to="/$org/$project/checks/new"
                params={{ org, project }}
                search={{ kind: template.kind }}
                onClick={() => stageCheckTemplate(template.id)}
                className="group flex h-full flex-col justify-between gap-3 rounded-lg border bg-card p-4 transition-colors hover:border-border-strong hover:bg-muted/40 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <div className="flex flex-col gap-2">
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 type-meta text-muted-foreground">
                      <KindIcon kind={template.kind} className="size-3.5 text-foreground" />
                      {kindLabel(template.kind)}
                    </span>
                    <Badge variant="outline" className="font-mono text-[11px] font-normal text-muted-foreground">
                      {template.badge}
                    </Badge>
                  </div>
                  <span className="font-medium text-foreground">{template.title}</span>
                  <span className="type-meta text-muted-foreground">{template.description}</span>
                </div>
                <span className="inline-flex items-center gap-1 type-meta font-medium text-link group-hover:underline">
                  Use template <ArrowRight className="size-3.5" />
                </span>
              </Link>
            </li>
          ))}
        </ul>
      </section>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-3 border-t pt-6">
        <p className="text-muted-foreground">Or start a browser check from a journey instead of code:</p>
        <div className="flex gap-2">
          <Button variant="outline" asChild>
            <Link to="/$org/$project/sessions" params={{ org, project }} search={{ create: true, preset: "recording" }}>
              <CircleDot /> Record a journey
            </Link>
          </Button>
          <Button variant="outline" asChild>
            <Link to="/$org/$project/agent-runs" params={{ org, project }} search={{ create: true }}>
              <Sparkles /> Write it with AI
            </Link>
          </Button>
        </div>
      </div>
    </div>
  );
}
