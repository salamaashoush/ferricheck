import { Activity, Bot, FlaskConical, MonitorPlay, Siren } from "lucide-react";
import type { LucideIcon } from "lucide-react";

export type ProductPath =
  | "/product/monitoring"
  | "/product/incidents"
  | "/product/test-suites"
  | "/product/browser-sessions"
  | "/product/agents";

/** The product pages, in the order the header's menu and the footer list them. */
export const PRODUCT: { to: ProductPath; title: string; blurb: string; icon: LucideIcon }[] = [
  {
    to: "/product/monitoring",
    title: "Monitoring",
    blurb: "Fourteen kinds of check, four browser engines, from our locations or inside your network.",
    icon: Activity,
  },
  {
    to: "/product/incidents",
    title: "Incidents and on-call",
    blurb: "Alert routes, escalation, on-call schedules, postmortems and status pages.",
    icon: Siren,
  },
  {
    to: "/product/test-suites",
    title: "Test suites",
    blurb: "Your Playwright-style suite on our workers, with flaky detection and reruns of what failed.",
    icon: FlaskConical,
  },
  {
    to: "/product/browser-sessions",
    title: "Browser sessions",
    blurb: "Hosted browsers for agents and CI over CDP or MCP, with live view and replay.",
    icon: MonitorPlay,
  },
  {
    to: "/product/agents",
    title: "Operated by your agent",
    blurb: "The whole product as an MCP server and a CLI, with monitoring kept as code.",
    icon: Bot,
  },
];

export const PRICING = "/pricing" as const;
