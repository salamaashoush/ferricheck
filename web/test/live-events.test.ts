import { describe, expect, test } from "bun:test";
import { stale } from "#/lib/live-events";
import type { EventKind } from "#/lib/live-events";

const ORG = "acme";
const keys = (type: EventKind, data = {}) => stale(ORG, type, data).map((key) => JSON.stringify(key));

describe("what each live event makes stale", () => {
  test("a completed run refreshes the check, its lists and its screenshots", () => {
    const run = keys("run.completed", { checkId: "c1" });
    expect(run).toContain(JSON.stringify(["org", ORG, "checks"]));
    expect(run).toContain(JSON.stringify(["org", ORG, "checks", "c1"]));
    expect(run).toContain(JSON.stringify(["org", ORG, "runs"]));
    expect(run).toContain(JSON.stringify(["org", ORG, "overview"]));
    expect(run).toContain(JSON.stringify(["org", ORG, "setup"]));
    expect(run).toContain(JSON.stringify(["org", ORG, "visual", "comparisons", { check: "c1" }]));
  });

  test("a run with no check refreshes no check of its own", () => {
    const run = keys("run.completed");
    expect(run.some((key) => key.includes("comparisons"))).toBe(false);
    expect(run).not.toContain(JSON.stringify(["org", ORG, "checks", undefined]));
  });

  test("every incident event refreshes incidents, follow-ups and deliveries", () => {
    for (const type of ["incident.opened", "incident.updated", "incident.resolved"] as const) {
      const incident = keys(type, { checkId: "c1" });
      expect(incident).toContain(JSON.stringify(["org", ORG, "incidents"]));
      expect(incident).toContain(JSON.stringify(["org", ORG, "follow-ups"]));
      expect(incident).toContain(JSON.stringify(["org", ORG, "deliveries"]));
      expect(incident).toContain(JSON.stringify(["org", ORG, "checks", "c1"]));
    }
  });

  test("a suite batch refreshes its run alone; a verdict the suites too", () => {
    const batch = keys("suite.updated", { suiteRunId: "r1", results: 3 });
    expect(batch).toContain(JSON.stringify(["org", ORG, "suites", "run", "r1"]));
    expect(batch).not.toContain(JSON.stringify(["org", ORG, "suites"]));
    const verdict = keys("suite.updated", { suiteRunId: "r1" });
    expect(verdict).toContain(JSON.stringify(["org", ORG, "suites"]));
    expect(verdict).toContain(JSON.stringify(["org", ORG, "visual", "comparisons", { suiteRun: "r1" }]));
    expect(keys("suite.updated")).toEqual([
      JSON.stringify(["org", ORG, "suites"]),
      JSON.stringify(["org", ORG, "setup"]),
    ]);
  });

  test("a job completes only its own job", () => {
    expect(keys("job.completed", { jobId: "j1" })).toEqual([JSON.stringify(["org", ORG, "jobs", "j1"])]);
    expect(keys("job.completed")).toEqual([]);
  });

  test("access changes refresh the whole organization", () => {
    expect(keys("access.updated")).toEqual([JSON.stringify(["org", ORG])]);
  });

  test("the rest map to their own lists", () => {
    expect(keys("run.diagnosed")).toEqual([
      JSON.stringify(["org", ORG, "runs"]),
      JSON.stringify(["org", ORG, "incidents"]),
    ]);
    expect(keys("check.updated")).toContain(JSON.stringify(["org", ORG, "checks"]));
    expect(keys("agent_run.updated")).toEqual([
      JSON.stringify(["org", ORG, "agent-runs"]),
      JSON.stringify(["org", ORG, "usage"]),
    ]);
    expect(keys("session.updated")).toContain(JSON.stringify(["org", ORG, "sessions"]));
    expect(keys("session.updated")).toContain(JSON.stringify(["org", ORG, "setup"]));
    expect(keys("location.updated")).toEqual([JSON.stringify(["org", ORG, "locations"])]);
    expect(keys("runner.updated")).toEqual([JSON.stringify(["org", ORG, "locations"])]);
    expect(keys("observability.updated")).toEqual([JSON.stringify(["org", ORG, "observability"])]);
    expect(keys("config.updated")).toContain(JSON.stringify(["org", ORG, "variables"]));
    expect(keys("agent.updated")).toContain(JSON.stringify(["me", "agents"]));
    expect(keys("project.updated")).toContain(JSON.stringify(["org", ORG, "projects"]));
    expect(keys("tunnel.updated")).toEqual([JSON.stringify(["org", ORG, "tunnels"])]);
    expect(keys("alerting.updated")).toContain(JSON.stringify(["org", ORG, "alert-routes"]));
    expect(keys("status_page.updated")).toEqual([JSON.stringify(["org", ORG, "status-pages"])]);
    expect(keys("visual.updated", { checkId: "c1" })).toContain(JSON.stringify(["org", ORG, "checks", "c1"]));
  });

  test("an unknown event makes nothing stale", () => {
    expect(keys("something.else" as EventKind)).toEqual([]);
  });
});
