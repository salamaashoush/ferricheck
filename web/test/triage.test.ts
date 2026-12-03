import { describe, expect, test } from "bun:test";
import type { SuiteTest, TestTriage } from "#/api/queries";
import { computeTriageCounts, parseIssueLink } from "#/components/app/triage";

function makeTest(outcome: string, triage: TestTriage | null = null, id = "t-1"): SuiteTest {
  return {
    testId: id,
    stableId: `stable-${id}`,
    titlePath: ["Suite", `Test ${id}`],
    file: "tests/example.spec.ts",
    tags: [],
    configProject: "",
    outcome,
    attempts: [],
    muted: outcome === "muted",
    triage,
  };
}

describe("parseIssueLink", () => {
  test("parses GitHub issue and pull request URLs", () => {
    expect(parseIssueLink("https://github.com/acme/ferricheck/issues/123")).toEqual({
      label: "#123",
      provider: "github",
    });
    expect(parseIssueLink("https://github.com/acme/ferricheck/issues/123#issuecomment-42")).toEqual({
      label: "#123",
      provider: "github",
    });
    expect(parseIssueLink("https://github.com/acme/ferricheck/pull/45")).toEqual({
      label: "PR #45",
      provider: "github",
    });
    expect(parseIssueLink("https://github.com/acme/ferricheck/pull/45/files")).toEqual({
      label: "PR #45",
      provider: "github",
    });
  });

  test("parses GitLab issue URLs", () => {
    expect(parseIssueLink("https://gitlab.com/acme/platform/app/-/issues/123")).toEqual({
      label: "#123",
      provider: "gitlab",
    });
    expect(parseIssueLink("https://gitlab.internal.example/team/repo/-/issues/77/")).toEqual({
      label: "#77",
      provider: "gitlab",
    });
  });

  test("parses Linear issue URLs", () => {
    expect(parseIssueLink("https://linear.app/acme/issue/ENG-42/checkout-timeout")).toEqual({
      label: "ENG-42",
      provider: "linear",
    });
    expect(parseIssueLink("https://linear.app/acme/issue/eng-7")).toEqual({
      label: "ENG-7",
      provider: "linear",
    });
  });

  test("parses Jira issue URLs", () => {
    expect(parseIssueLink("https://acme.atlassian.net/browse/PROJ-99")).toEqual({
      label: "PROJ-99",
      provider: "jira",
    });
    expect(parseIssueLink("https://jira.example.com/browse/ops_1-404/")).toEqual({
      label: "OPS_1-404",
      provider: "jira",
    });
  });

  test("falls back to hostname for generic http and https URLs", () => {
    expect(parseIssueLink("https://issues.example.com/tickets/abc-1")).toEqual({
      label: "issues.example.com",
      provider: "link",
    });
    expect(parseIssueLink("  http://tracker.local:8080/bug/9  ")).toEqual({
      label: "tracker.local",
      provider: "link",
    });
  });

  test("rejects unsafe schemes, empty strings, and malformed URLs", () => {
    expect(parseIssueLink("javascript:alert(1)")).toBeNull();
    expect(parseIssueLink("JAVASCRIPT:alert(1)")).toBeNull();
    expect(parseIssueLink("file:///etc/passwd")).toBeNull();
    expect(parseIssueLink("data:text/html,<script>alert(1)</script>")).toBeNull();
    expect(parseIssueLink("ftp://files.example.com/issue/1")).toBeNull();
    expect(parseIssueLink("")).toBeNull();
    expect(parseIssueLink("   ")).toBeNull();
    expect(parseIssueLink("not a url")).toBeNull();
    expect(parseIssueLink("://missing-scheme.example.com")).toBeNull();
  });
});

describe("computeTriageCounts", () => {
  test("returns zeroes when no triageable tests exist", () => {
    expect(computeTriageCounts([])).toEqual({
      total: 0,
      untriaged: 0,
      byCategory: {
        product_bug: 0,
        automation_bug: 0,
        environment: 0,
        flaky: 0,
        to_investigate: 0,
      },
    });
  });

  test("counts only failed, flaky, and muted tests and ignores passed or skipped", () => {
    const updatedAt = "2026-12-03T12:00:00Z";
    const tests: SuiteTest[] = [
      makeTest("passed", null, "1"),
      makeTest("passed", { category: "product_bug", updatedAt }, "2"),
      makeTest("skipped", null, "3"),
      makeTest("pending", null, "4"),
      makeTest("failed", { category: "product_bug", updatedAt }, "5"),
      makeTest("failed", { category: "product_bug", updatedAt }, "6"),
      makeTest("failed", { category: "automation_bug", updatedAt }, "7"),
      makeTest("flaky", { category: "flaky", updatedAt }, "8"),
      makeTest("muted", { category: "environment", updatedAt }, "9"),
      makeTest("failed", { category: "to_investigate", updatedAt }, "10"),
      makeTest("failed", null, "11"),
      makeTest("flaky", { category: null, note: "Still checking", updatedAt }, "12"),
      makeTest("muted", null, "13"),
    ];

    expect(computeTriageCounts(tests)).toEqual({
      total: 9,
      untriaged: 3,
      byCategory: {
        product_bug: 2,
        automation_bug: 1,
        environment: 1,
        flaky: 1,
        to_investigate: 1,
      },
    });
  });
});
