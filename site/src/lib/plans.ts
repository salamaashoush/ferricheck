import { APP_URL } from "#/lib/urls";

export type PlanId = "free" | "pro" | "team" | "enterprise";
export type Allowance = "never" | "on_failure" | "always";

export type PlanPrice = {
  baseMinor: number;
  currency: string;
  interval: string;
  includedMinutes: number;
  overagePerMinute: string;
  agentPerCent?: string | null;
};

export type PlanLimits = {
  maxChecks: number;
  maxBrowserChecks: number;
  minIntervalSeconds: number;
  minBrowserIntervalSeconds: number;
  maxLocationsPerCheck: number;
  maxConcurrentJobs: number;
  maxConcurrentBrowserJobs: number;
  maxSessions: number;
  maxSessionSeconds: number;
  sessionReplays: boolean;
  maxBrowserProfiles: number;
  maxTunnels: number;
  retentionDays: number;
  runDetailDays: number;
  artifactDays: number;
  trace: Allowance;
  video: Allowance;
  videoDays: number;
  auditDays: number;
  maxShareLinkDays: number;
  maxMembers: number;
  aiMonthlyCalls: number;
  agentMonthlyCents: number;
  keyRequestsPerMinute: number;
  maxPhonePages: number;
  maxCustomRoles: number;
  maxAllowedNetworks: number;
  maxAuditDestinations: number;
};

export type PlanEntry = {
  id: PlanId;
  name: string;
  price?: PlanPrice | null;
  assigned: boolean;
  browserMinutes?: number | null;
  limits: PlanLimits;
};

export type PlanCatalogue = {
  billing: boolean;
  trialDays: number;
  phonePaging: boolean;
  contact?: string | null;
  plans: PlanEntry[];
};

/** Static fallback catalogue displayed immediately and whenever the control plane is unreachable. */
export const FALLBACK_CATALOGUE: PlanCatalogue = {
  billing: true,
  trialDays: 14,
  phonePaging: true,
  contact: null,
  plans: [
    {
      id: "free",
      name: "Free",
      price: null,
      assigned: false,
      browserMinutes: 60,
      limits: {
        maxChecks: 10,
        maxBrowserChecks: 3,
        minIntervalSeconds: 60,
        minBrowserIntervalSeconds: 300,
        maxLocationsPerCheck: 2,
        maxConcurrentJobs: 10,
        maxConcurrentBrowserJobs: 2,
        maxSessions: 2,
        maxSessionSeconds: 900,
        sessionReplays: false,
        maxBrowserProfiles: 1,
        maxTunnels: 1,
        retentionDays: 30,
        runDetailDays: 30,
        artifactDays: 7,
        trace: "on_failure",
        video: "never",
        videoDays: 0,
        auditDays: 30,
        maxShareLinkDays: 7,
        maxMembers: 5,
        aiMonthlyCalls: 25,
        agentMonthlyCents: 100,
        keyRequestsPerMinute: 60,
        maxPhonePages: 0,
        maxCustomRoles: 0,
        maxAllowedNetworks: 0,
        maxAuditDestinations: 0,
      },
    },
    {
      id: "pro",
      name: "Pro",
      price: {
        baseMinor: 2900,
        currency: "usd",
        interval: "month",
        includedMinutes: 2000,
        overagePerMinute: "0.25",
        agentPerCent: "1.3",
      },
      assigned: false,
      browserMinutes: 2000,
      limits: {
        maxChecks: 100,
        maxBrowserChecks: 50,
        minIntervalSeconds: 60,
        minBrowserIntervalSeconds: 300,
        maxLocationsPerCheck: 4,
        maxConcurrentJobs: 50,
        maxConcurrentBrowserJobs: 10,
        maxSessions: 10,
        maxSessionSeconds: 3600,
        sessionReplays: true,
        maxBrowserProfiles: 10,
        maxTunnels: 5,
        retentionDays: 90,
        runDetailDays: 30,
        artifactDays: 30,
        trace: "always",
        video: "on_failure",
        videoDays: 14,
        auditDays: 90,
        maxShareLinkDays: 30,
        maxMembers: 15,
        aiMonthlyCalls: 500,
        agentMonthlyCents: 1000,
        keyRequestsPerMinute: 300,
        maxPhonePages: 100,
        maxCustomRoles: 5,
        maxAllowedNetworks: 10,
        maxAuditDestinations: 1,
      },
    },
    {
      id: "team",
      name: "Team",
      price: {
        baseMinor: 9900,
        currency: "usd",
        interval: "month",
        includedMinutes: 10000,
        overagePerMinute: "0.2",
        agentPerCent: "1.3",
      },
      assigned: false,
      browserMinutes: 10000,
      limits: {
        maxChecks: 500,
        maxBrowserChecks: 250,
        minIntervalSeconds: 30,
        minBrowserIntervalSeconds: 60,
        maxLocationsPerCheck: 6,
        maxConcurrentJobs: 200,
        maxConcurrentBrowserJobs: 50,
        maxSessions: 30,
        maxSessionSeconds: 7200,
        sessionReplays: true,
        maxBrowserProfiles: 50,
        maxTunnels: 20,
        retentionDays: 90,
        runDetailDays: 30,
        artifactDays: 90,
        trace: "always",
        video: "on_failure",
        videoDays: 30,
        auditDays: 365,
        maxShareLinkDays: 90,
        maxMembers: 50,
        aiMonthlyCalls: 2500,
        agentMonthlyCents: 5000,
        keyRequestsPerMinute: 1200,
        maxPhonePages: 500,
        maxCustomRoles: 25,
        maxAllowedNetworks: 50,
        maxAuditDestinations: 5,
      },
    },
    {
      id: "enterprise",
      name: "Enterprise",
      price: null,
      assigned: true,
      browserMinutes: null,
      limits: {
        maxChecks: 100000,
        maxBrowserChecks: 10000,
        minIntervalSeconds: 10,
        minBrowserIntervalSeconds: 30,
        maxLocationsPerCheck: 20,
        maxConcurrentJobs: 2000,
        maxConcurrentBrowserJobs: 500,
        maxSessions: 200,
        maxSessionSeconds: 14400,
        sessionReplays: true,
        maxBrowserProfiles: 500,
        maxTunnels: 200,
        retentionDays: 365,
        runDetailDays: 90,
        artifactDays: 365,
        trace: "always",
        video: "always",
        videoDays: 90,
        auditDays: 730,
        maxShareLinkDays: 365,
        maxMembers: 500,
        aiMonthlyCalls: 25000,
        agentMonthlyCents: 50000,
        keyRequestsPerMinute: 6000,
        maxPhonePages: 5000,
        maxCustomRoles: 100,
        maxAllowedNetworks: 200,
        maxAuditDestinations: 20,
      },
    },
  ],
};

export async function fetchPublicPlans(signal?: AbortSignal): Promise<PlanCatalogue | null> {
  try {
    const response = await fetch(`${APP_URL}/api/v1/public/plans`, {
      headers: { accept: "application/json" },
      signal,
    });
    if (!response.ok) return null;
    const data = (await response.json()) as Partial<PlanCatalogue>;
    if (!data || !Array.isArray(data.plans) || data.plans.length === 0) return null;
    return data as PlanCatalogue;
  } catch {
    return null;
  }
}

const numberFormat = new Intl.NumberFormat("en");
export function count(value: number): string {
  return numberFormat.format(value);
}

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

function span(seconds: number): string {
  if (seconds < 60) return `${seconds} s`;
  if (seconds < 3600) return `${count(seconds / 60)} min`;
  return `${count(seconds / 3600)} h`;
}

/** How long a plan keeps every run's full row within its history: "every run for 30" days, or "every run" throughout. */
export function everyRun(limits: PlanEntry["limits"]): string {
  return limits.runDetailDays >= limits.retentionDays ? "every run" : `every run for ${count(limits.runDetailDays)}`;
}

const KEEP: Record<Allowance, string | null> = {
  never: null,
  on_failure: "On failure",
  always: "Every run",
};

export type ComparisonRow = {
  label: string;
  values: (string | null)[];
};
export type ComparisonGroup = { title: string; rows: ComparisonRow[] };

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

/** A plan's price in one line: "$29 a month", "$0", or how it is arranged. */
export function priceLine(plan: PlanEntry, catalogue: PlanCatalogue): string | null {
  if (plan.price) return basePrice(plan);
  if (plan.assigned) return catalogue.billing ? "By agreement" : null;
  return catalogue.billing ? money(0, "usd") : null;
}
