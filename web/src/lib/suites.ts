import type { SuiteRunSummary } from "#/api/queries";

/** A test's title path without its file, which the row shows apart. */
export function testTitle(titlePath: string[]): string {
  return titlePath.length > 1 ? titlePath.slice(1).join(" › ") : (titlePath[0] ?? "");
}

/**
 * What names a run: its commit's subject, else the short commit, else the
 * random end of its id, since a UUIDv7's start is its creation time and
 * runs started together share it.
 */
export function suiteRunName(run: Pick<SuiteRunSummary, "id" | "ci">): string {
  if (run.ci.message) return run.ci.message;
  if (run.ci.commit) return `Run ${run.ci.commit.slice(0, 7)}`;
  return `Run ${run.id.slice(-8)}`;
}
