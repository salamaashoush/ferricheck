/** Every organization-scoped key starts with `['org', slug]`, so a live
 * event or a switch of organization can invalidate the lot at once. */
export const keys = {
  me: ["me"] as const,
  org: (org: string) => ["org", org] as const,
  checks: (org: string) => ["org", org, "checks"] as const,
  check: (org: string, id: string) => ["org", org, "checks", id] as const,
  runs: (org: string) => ["org", org, "runs"] as const,
  incidents: (org: string) => ["org", org, "incidents"] as const,
  agentRuns: (org: string) => ["org", org, "agent-runs"] as const,
  sessions: (org: string) => ["org", org, "sessions"] as const,
  suites: (org: string) => ["org", org, "suites"] as const,
  tunnels: (org: string) => ["org", org, "tunnels"] as const,
  visual: (org: string) => ["org", org, "visual"] as const,
};
