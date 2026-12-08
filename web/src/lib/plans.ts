import type { Schemas } from "#/api/client";
import { count } from "#/lib/format";

export type PlanCatalogue = Schemas["PlanCatalogue"];
export type PlanEntry = Schemas["PlanEntry"];
export type PlanPrice = Schemas["PlanPrice"];

const formats = new Map<string, Intl.NumberFormat>();

function format(currency: string, digits: number, most = digits) {
  const key = `${currency}:${digits}:${most}`;
  let found = formats.get(key);
  if (!found) {
    found = new Intl.NumberFormat("en-US", {
      style: "currency",
      currency: currency.toUpperCase(),
      minimumFractionDigits: digits,
      maximumFractionDigits: most,
    });
    formats.set(key, found);
  }
  return found;
}

/** "$29" or "$29.20" from the currency's minor units. */
export function money(minor: number, currency: string): string {
  return format(currency, minor % 100 === 0 ? 0 : 2).format(minor / 100);
}

/** An amount on an invoice: always to the cent. */
export function amount(minor: number, currency: string): string {
  return format(currency, 2).format(minor / 100);
}

/** What one browser minute beyond the included ones costs: "$0.002". */
export function minuteRate(price: PlanPrice): string {
  return format(price.currency, 2, 6).format(Number(price.overagePerMinute) / 100);
}

/** What a dollar of the agent's model cost past its credit is billed: "$1.30". */
export function agentRate(price: PlanPrice): string | null {
  return price.agentPerCent ? amount(Number(price.agentPerCent) * 100, price.currency) : null;
}

/** What `minutes` of browser time in one interval cost beyond the plan's base, in minor units. */
export function overageMinor(price: PlanPrice, minutes: number): number {
  return Math.round(Math.max(0, minutes - price.includedMinutes) * Number(price.overagePerMinute));
}

/** Whole browser minutes from seconds, as a meter shows them. */
export function browserMinutes(seconds: number): number {
  return Math.floor(seconds / 60);
}

function span(seconds: number): string {
  if (seconds < 60) return `${seconds} s`;
  if (seconds < 3600) return `${count(seconds / 60)} min`;
  return `${count(seconds / 3600)} h`;
}

/** How long a plan keeps every run's full row within its history: "every run for 30" days, or "every run" throughout. */
export function everyRun(limits: PlanEntry["limits"]): string {
  return limits.runDetailDays >= limits.retentionDays ? "every run" : `every run for ${count(limits.runDetailDays)}`;
}

const KEEP: Record<Schemas["Allowance"], string | null> = {
  never: null,
  on_failure: "On failure",
  always: "Every run",
};

export type ComparisonRow = {
  label: string;
  /** One per plan, in the catalogue's order; a plan without the row's feature has none. */
  values: (string | null)[];
};
export type ComparisonGroup = { title: string; rows: ComparisonRow[] };

/**
 * The plans side by side, every row read from the catalogue's limits and
 * prices, so the table cannot say anything the server does not enforce. A
 * row no plan has a value for is left out.
 */
export function comparison(catalogue: PlanCatalogue): ComparisonGroup[] {
  const plans = catalogue.plans;
  const row = (label: string, value: (plan: PlanEntry) => string | null): ComparisonRow => ({
    label,
    values: plans.map(value),
  });
  const limit = (label: string, value: (limits: PlanEntry["limits"]) => string | null) =>
    row(label, (plan) => value(plan.limits));
  const days = (n: number) => `${count(n)} days`;
  const groups: ComparisonGroup[] = [
    {
      title: "Browser time",
      rows: [
        row("Browser minutes on ferricheck's locations", (plan) =>
          plan.browserMinutes == null
            ? plan.assigned && catalogue.billing
              ? "By agreement"
              : null
            : `${count(plan.browserMinutes)} a ${plan.price?.interval ?? "month"}`,
        ),
        row("Each minute after", (plan) => (plan.price ? minuteRate(plan.price) : null)),
        row("Browser time on your own runners", () => (catalogue.billing ? "Unmetered" : null)),
        limit("Browser sessions at once", (l) => count(l.maxSessions)),
        limit("Longest session", (l) => span(l.maxSessionSeconds)),
        limit("Session replays", (l) => (l.sessionReplays ? "Included" : null)),
        limit("Browser profiles kept signed in", (l) => count(l.maxBrowserProfiles)),
        row("Sessions through your own proxy", () => "Included"),
      ],
    },
    {
      title: "Checks",
      rows: [
        limit("Checks", (l) => count(l.maxChecks)),
        limit("Browser checks", (l) => count(l.maxBrowserChecks)),
        limit("Shortest interval", (l) => span(l.minIntervalSeconds)),
        limit("Shortest browser interval", (l) => span(l.minBrowserIntervalSeconds)),
        limit("Locations per check", (l) => count(l.maxLocationsPerCheck)),
        limit("Jobs at once at each of ferricheck's locations", (l) => count(l.maxConcurrentJobs)),
        limit("Browser jobs at once at each of ferricheck's locations", (l) => count(l.maxConcurrentBrowserJobs)),
        limit("Tunnels into private networks", (l) => count(l.maxTunnels)),
      ],
    },
    {
      title: "Evidence and history",
      rows: [
        limit("Run history", (l) => `${days(l.retentionDays)}, ${everyRun(l)}`),
        limit("Traces and screenshots kept", (l) => days(l.artifactDays)),
        limit("Trace recorded", (l) => KEEP[l.trace]),
        limit("Video recorded", (l) => KEEP[l.video]),
        limit("Video kept", (l) => (l.video === "never" ? null : days(l.videoDays))),
        limit("Audit log", (l) => days(l.auditDays)),
        limit("Share links open for up to", (l) => days(l.maxShareLinkDays)),
      ],
    },
    {
      title: "People and automation",
      rows: [
        limit("Members", (l) => count(l.maxMembers)),
        limit("AI failure explanations a month", (l) => (l.aiMonthlyCalls > 0 ? count(l.aiMonthlyCalls) : null)),
        limit("Agent credit a month", (l) => (l.agentMonthlyCents > 0 ? money(l.agentMonthlyCents, "usd") : null)),
        row("Each dollar of agent model cost after", (plan) => (plan.price ? agentRate(plan.price) : null)),
        limit("API requests a minute, per key", (l) => count(l.keyRequestsPerMinute)),
        limit("Texts and calls paging people a month", (l) =>
          catalogue.phonePaging && l.maxPhonePages > 0 ? count(l.maxPhonePages) : null,
        ),
      ],
    },
    {
      title: "Security and compliance",
      rows: [
        row("Passkeys and two-factor authentication", () => "Included"),
        limit("Custom roles", (l) => (l.maxCustomRoles > 0 ? count(l.maxCustomRoles) : null)),
        limit("Network allowlist", (l) =>
          l.maxAllowedNetworks > 0 ? `Up to ${count(l.maxAllowedNetworks)} ranges` : null,
        ),
        limit("Audit log to S3, Splunk, Datadog, Elastic & webhooks", (l) =>
          l.maxAuditDestinations > 0
            ? `${count(l.maxAuditDestinations)} ${l.maxAuditDestinations === 1 ? "destination" : "destinations"}`
            : null,
        ),
      ],
    },
  ];
  return groups
    .map((group) => ({ ...group, rows: group.rows.filter((r) => r.values.some((value) => value !== null)) }))
    .filter((group) => group.rows.length > 0);
}

/** "$29 a month", or nothing for a plan without a price. */
export function basePrice(plan: PlanEntry): string | null {
  return plan.price ? `${money(plan.price.baseMinor, plan.price.currency)} a ${plan.price.interval}` : null;
}
