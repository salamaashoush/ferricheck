import { BellRing, Bot, Gauge, Globe, MonitorPlay, Sparkles } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { cn } from "cn";
import { StatusBadge } from "#/components/app/status";
import { Card } from "#/components/ui/card";
import { Logo } from "#/components/app/brand";

type Run = "ok" | "slow" | "fail";

/** Thirty runs, oldest first, written out so the picture never changes. */
function runs(pattern: string): Run[] {
  return [...pattern].map((c) => (c === "x" ? "fail" : c === "~" ? "slow" : "ok"));
}

const MONITORS: Array<{ name: string; icon: LucideIcon; kind: string; stat: string; runs: Run[]; incident?: boolean }> =
  [
    {
      name: "api.acme.com/health",
      icon: Globe,
      kind: "HTTP",
      stat: "100%",
      runs: runs(".............................."),
    },
    {
      name: "Checkout flow",
      icon: MonitorPlay,
      kind: "Browser",
      stat: "93.3%",
      runs: runs("........................~...xx"),
      incident: true,
    },
    { name: "Sign in", icon: MonitorPlay, kind: "Browser", stat: "100%", runs: runs("..............................") },
    { name: "acme.com", icon: Gauge, kind: "Vitals", stat: "LCP 1.2s", runs: runs("......~.........~............") },
  ];

const BAR: Record<Run, string> = { ok: "bg-ok", slow: "bg-warn", fail: "bg-destructive" };

const FEATURES: Array<{ icon: LucideIcon; title: string; body: string }> = [
  {
    icon: MonitorPlay,
    title: "Real browsers, not pings",
    body: "Sign-up and checkout run end to end in Chrome, with a trace for every failure.",
  },
  {
    icon: Sparkles,
    title: "Checks that write themselves",
    body: "Describe a journey in a sentence; AI writes the check and explains every failure.",
  },
  {
    icon: BellRing,
    title: "The right person, once",
    body: "Incidents open on repeated failures and reach Slack, PagerDuty or email.",
  },
  {
    icon: Bot,
    title: "Browsers for your agents",
    body: "An agent asks for a browser over MCP or CDP, drives it on your runners, and you watch or take over live.",
  },
];

/** The marketing side of the sign-in pages: what the product does, shown in its own idiom. */
export function AuthShowcase() {
  return (
    <div className="relative hidden overflow-hidden border-l bg-muted/40 lg:flex lg:flex-col lg:justify-center">
      <div
        aria-hidden="true"
        className="absolute inset-0 bg-[radial-gradient(var(--border)_1px,transparent_1px)] [background-size:20px_20px] [mask-image:radial-gradient(ellipse_at_center,black_40%,transparent_75%)]"
      />
      <div className="relative mx-auto flex w-full max-w-lg flex-col gap-8 px-10 py-10">
        <div className="flex flex-col gap-3">
          <h2 className="text-3xl font-semibold tracking-tight text-balance">
            Know it&rsquo;s broken before your customers do.
          </h2>
          <p className="text-pretty text-muted-foreground">
            Synthetic monitoring for your APIs and the journeys that make you money.
          </p>
        </div>

        <div aria-hidden="true" className="relative">
          <Card className="gap-0 py-0 shadow-lg">
            <div className="flex items-center justify-between border-b px-4 py-3">
              <div className="flex items-center gap-2 text-sm font-medium">
                <Logo className="size-4" />
                Monitors
              </div>
              <span className="text-xs text-muted-foreground">Last 30 runs</span>
            </div>
            <ul className="divide-y">
              {MONITORS.map((monitor) => (
                <li key={monitor.name} className="flex items-center gap-3 px-4 py-3">
                  <monitor.icon className="size-4 shrink-0 text-muted-foreground" />
                  <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-sm font-medium">{monitor.name}</span>
                      {monitor.incident && <StatusBadge status="open" label="Incident" className="type-meta" />}
                      <span className="ml-auto shrink-0 text-xs text-muted-foreground tabular-nums">
                        {monitor.stat}
                      </span>
                    </div>
                    <div className="flex gap-[3px]">
                      {monitor.runs.map((run, index) => (
                        <span key={index} className={cn("h-5 flex-1 rounded-[2px]", BAR[run])} />
                      ))}
                    </div>
                  </div>
                </li>
              ))}
            </ul>
          </Card>
          <Card className="absolute -right-6 -bottom-12 w-72 gap-1 px-4 py-3 shadow-xl">
            <div className="flex items-center gap-2 text-xs text-muted-foreground">
              <BellRing className="size-3.5" />
              #ops-alerts · now
            </div>
            <p className="text-sm font-medium">Checkout flow is failing in 2 locations</p>
            <p className="text-xs text-muted-foreground">Step &ldquo;Pay&rdquo; timed out after 30s · trace attached</p>
          </Card>
        </div>

        <ul className="mt-10 flex flex-col gap-4">
          {FEATURES.map((feature) => (
            <li key={feature.title} className="flex gap-3">
              <div className="flex size-8 shrink-0 items-center justify-center rounded-md border bg-background">
                <feature.icon className="size-4" />
              </div>
              <div className="flex flex-col gap-0.5">
                <span className="text-sm font-medium">{feature.title}</span>
                <span className="text-sm text-pretty text-muted-foreground">{feature.body}</span>
              </div>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
