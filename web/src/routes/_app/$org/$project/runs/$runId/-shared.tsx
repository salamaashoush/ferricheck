import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useCallback, useMemo } from "react";
import {
  checkQuery,
  locationNamesQuery,
  runContextQuery,
  runNetworkQuery,
  runQuery,
  runTestsQuery,
} from "#/api/queries";
import { valueDifferences } from "#/components/app/run-values";
import { differences } from "#/components/app/run/story";
import type { Frame } from "#/components/app/run/types";
import { hasLog } from "./-tabs";
import { artifactKind, runStatus } from "#/lib/runs";

/** Where heartbeat results are recorded: the control plane, not a runner. */
const CONTROL_PLANE = "00000000-0000-0000-0000-000000000001";

/**
 * Everything the run's header and each of its tabs read. Every query is the
 * layout's own, so a tab answers from the cache instead of fetching again.
 * A page opened through a share link reads the run's own routes alone, so
 * it is given its location's name rather than reading every location's.
 */
export function useRunPage(org: string, project: string, runId: string, shared?: { locationName: string | null }) {
  const { data: run } = useSuspenseQuery(runQuery(org, project, runId));
  const locationsData = useQuery({ ...locationNamesQuery(org), enabled: !shared }).data;
  const locations = useMemo(() => locationsData ?? [], [locationsData]);
  const { data: context } = useSuspenseQuery(runContextQuery(org, project, runId));
  const browser = run.checkKind === "browser";
  const network = useQuery({ ...runNetworkQuery(org, project, runId), enabled: hasLog(run) }).data;
  const check = useQuery({ ...checkQuery(org, project, run.checkId), enabled: browser && !shared }).data;
  const tests = useQuery({ ...runTestsQuery(org, project, runId), enabled: browser }).data;
  const locationName = useCallback(
    (id: string | null | undefined) =>
      !id || id === CONTROL_PLANE
        ? "Control plane"
        : (locations.find((l) => l.id === id)?.name ??
          (shared && id === run.locationId ? shared.locationName : null) ??
          "Unknown"),
    [locations, shared, run.locationId],
  );
  const shown = runStatus(run);
  const failed = shown === "failed" || shown === "error";
  const now = Date.now();
  const artifactUrl = (name: string) => `/api/v1/orgs/${org}/projects/${project}/runs/${runId}/artifacts/${name}`;
  const frameUrl = (frame: Frame) => `${artifactUrl(frame.trace)}/entries/${encodeURIComponent(frame.entry)}`;
  const live = run.artifacts.filter((a) => !a.expiresAt || new Date(a.expiresAt).getTime() > now);
  const script =
    check && check.config && "script" in check.config && check.version === run.checkVersion
      ? (check.config as { script: string }).script
      : undefined;
  // A value read differently is often the reason, so it comes first.
  const changes =
    failed && context.diff && context.lastPass
      ? [
          ...valueDifferences(context.valueChanges),
          ...differences(context.diff, { now: run.checkVersion, before: context.lastPassVersion }),
        ]
      : [];
  const consoleLines = [...(network?.console ?? run.detail.console ?? [])];
  return {
    run,
    context,
    browser,
    network,
    tests,
    script,
    locationName,
    location: locationName(run.locationId),
    shown,
    failed,
    now,
    artifactUrl,
    frameUrl,
    files: run.artifacts
      .filter((a) => artifactKind(a) !== "detail")
      .map((a) => ({ ...a, kind: artifactKind(a), href: artifactUrl(a.name) })),
    trace: live.find((a) => artifactKind(a) === "trace"),
    screenshot: live.find((a) => artifactKind(a) === "screenshot"),
    videos: live.filter((a) => artifactKind(a) === "video"),
    changes,
    consoleLines,
    /** Page errors and console messages together, what the Console tab counts. */
    consoleCount: consoleLines.length + (run.detail.pageErrors ?? []).length,
  };
}

export type RunPage = ReturnType<typeof useRunPage>;
