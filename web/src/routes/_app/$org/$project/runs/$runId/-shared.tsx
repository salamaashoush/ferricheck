import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useCallback } from "react";
import {
  checkQuery,
  locationNamesQuery,
  runContextQuery,
  runNetworkQuery,
  runQuery,
  runTestsQuery,
} from "#/api/queries";
import { valueDifferences } from "#/components/app/run-values";
import { artifactKind } from "#/components/app/run/common";
import { differences } from "#/components/app/run/story";
import type { Frame, Run } from "#/components/app/run/types";
import { runStatus } from "#/components/app/status";

/** Where heartbeat results are recorded: the control plane, not a runner. */
const CONTROL_PLANE = "00000000-0000-0000-0000-000000000001";

/** Whether a run kept the log the network, console and frames come from. */
export const hasLog = (run: Run) => run.artifacts.some((a) => a.name === "detail.json.gz");

/**
 * Everything the run's header and each of its tabs read. Every query is the
 * layout's own, so a tab answers from the cache instead of fetching again.
 */
export function useRunPage(org: string, project: string, runId: string) {
  const { data: run } = useSuspenseQuery(runQuery(org, project, runId));
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const { data: context } = useSuspenseQuery(runContextQuery(org, project, runId));
  const browser = run.checkKind === "browser";
  const network = useQuery({ ...runNetworkQuery(org, project, runId), enabled: hasLog(run) }).data;
  const check = useQuery({ ...checkQuery(org, project, run.checkId), enabled: browser }).data;
  const tests = useQuery({ ...runTestsQuery(org, project, runId), enabled: browser }).data;
  const locationName = useCallback(
    (id: string | null | undefined) =>
      !id || id === CONTROL_PLANE ? "Control plane" : (locations.find((l) => l.id === id)?.name ?? "Unknown"),
    [locations],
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
