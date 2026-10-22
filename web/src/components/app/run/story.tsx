import type { ReactNode } from "react";
import { Redacted } from "#/components/app/run/common";
import type { Difference } from "#/components/app/run/common";
import type { RunContext, RunDiff } from "#/components/app/run/types";
import { clock, ms } from "#/lib/format";

/** The streak and the last pass, as the verdict's second line. */
export function streakLine(context: RunContext, location: string): ReactNode {
  if (context.recent.length <= 1 && !context.lastPass) return `This was its first run at ${location}.`;
  const parts: string[] = [];
  if (context.consecutiveFailures > 1 && context.failingSince) {
    parts.push(
      `Failing at ${location} since ${clock(context.failingSince)}, ${context.consecutiveFailures} runs in a row.`,
    );
  } else if (context.consecutiveFailures === 1) {
    parts.push(`First failure at ${location}.`);
  }
  if (context.lastPass) {
    parts.push(`Last passed at ${clock(context.lastPass.startedAt)}, in ${ms(context.lastPass.durationMs)}.`);
  } else {
    parts.push(`It has never passed at ${location}.`);
  }
  return parts.join(" ");
}

/** "Both attempts failed with the same error", or how they differed. */
export function attemptsLine(attempts: RunContext["attempts"]): string | undefined {
  if (attempts.length < 2) return undefined;
  const failed = attempts.filter((a) => a.status === "failed" || a.status === "error");
  const all = attempts.length === 2 ? "Both" : `All ${attempts.length}`;
  if (failed.length === attempts.length) {
    const same = new Set(failed.map((a) => a.error ?? "")).size === 1;
    return same ? `${all} attempts failed with the same error.` : `${all} attempts failed, with different errors.`;
  }
  if (failed.length === 0) return `${all} attempts passed.`;
  const passed = attempts.findIndex((a) => a.status === "passed");
  return `Attempt ${passed + 1} passed after ${failed.length} failed.`;
}

function joinSteps(items: string[]): string {
  if (items.length <= 1) return items.join("");
  return `${items.slice(0, -1).join(", ")} and ${items.at(-1)}`;
}

/** What differs from the last pass, one sentence each; what did not, in one. */
export function differences(diff: RunDiff, versions: { now?: number | null; before?: number | null }): Difference[] {
  const items: Difference[] = [];
  const same: string[] = [];
  for (const step of diff.steps ?? []) {
    const n = step.index + 1;
    if (step.statusBefore && step.status !== step.statusBefore) {
      items.push({
        kind: "changed",
        text: (
          <>
            Step {n}, <Redacted text={step.title} />, failed after{" "}
            <span className="tabular-nums">{ms(step.durationMs)}</span>. It passed in{" "}
            <span className="tabular-nums">{ms(step.durationBeforeMs)}</span> last time.
          </>
        ),
      });
    } else if (step.statusBefore == null && step.status !== "passed") {
      items.push({
        kind: "changed",
        text: (
          <>
            Step {n}, <Redacted text={step.title} />, failed; the last pass had no step like it.
          </>
        ),
      });
    } else if (step.durationBeforeMs != null) {
      const slower = step.durationMs > step.durationBeforeMs * 2 && step.durationMs - step.durationBeforeMs > 500;
      if (slower) {
        items.push({
          kind: "changed",
          tone: "warn",
          text: (
            <>
              Step {n}, <Redacted text={step.title} />, took <span className="tabular-nums">{ms(step.durationMs)}</span>
              , against <span className="tabular-nums">{ms(step.durationBeforeMs)}</span>.
            </>
          ),
        });
      } else {
        same.push(`${n} (${ms(step.durationMs)}, was ${ms(step.durationBeforeMs)})`);
      }
    }
  }
  if (same.length > 0) {
    items.push({
      kind: "same",
      text: (
        <>
          {same.length === 1 ? "Step" : "Steps"} {joinSteps(same)} passed as before.
        </>
      ),
    });
  }

  const requests = diff.requests;
  if (requests) {
    for (const change of requests.changed) {
      items.push({
        kind: "changed",
        tone: change.statusBefore === 0 ? "neutral" : "bad",
        text: (
          <>
            <code className="font-mono type-meta break-all">
              <Redacted text={change.request} />
            </code>{" "}
            {change.status === 0 ? "failed" : `answered ${change.status}`}; last time it{" "}
            {change.statusBefore === 0 ? "had not finished when the run ended" : `answered ${change.statusBefore}`}.
          </>
        ),
      });
    }
    for (const added of requests.added) {
      items.push({
        kind: "added",
        tone: "warn",
        text: (
          <>
            New request{" "}
            <code className="font-mono type-meta break-all">
              <Redacted text={added} />
            </code>
          </>
        ),
      });
    }
    for (const removed of requests.removed) {
      items.push({
        kind: "removed",
        tone: "warn",
        text: (
          <>
            No longer requested:{" "}
            <code className="font-mono type-meta break-all">
              <Redacted text={removed} />
            </code>
          </>
        ),
      });
    }
    if (requests.added.length + requests.removed.length + requests.changed.length === 0) {
      items.push({
        kind: "same",
        text: <>The same {requests.same} requests as the last pass, each with the same status.</>,
      });
    }
  }

  const accessibility = diff.accessibility;
  if (accessibility) {
    for (const rule of accessibility.newRules) {
      items.push({
        kind: "added",
        text: (
          <>
            New violation of <code className="font-mono type-meta">{rule}</code> since the last pass.
          </>
        ),
      });
    }
    if (accessibility.newNodes.length > 0) {
      const rules = [...new Set(accessibility.newNodes.map((node) => node.rule))];
      items.push({
        kind: "added",
        tone: "warn",
        text: (
          <>
            {accessibility.newNodes.length} more{" "}
            {accessibility.newNodes.length === 1 ? "element fails" : "elements fail"}{" "}
            <code className="font-mono type-meta">{rules.join(", ")}</code>, already violated at the last pass.
          </>
        ),
      });
    }
    for (const rule of accessibility.fixedRules) {
      items.push({
        kind: "removed",
        tone: "ok",
        text: (
          <>
            <code className="font-mono type-meta">{rule}</code> is no longer violated.
          </>
        ),
      });
    }
  }

  const http = diff.http;
  if (http) {
    const phases = [
      ["DNS", "dnsMs"],
      ["Connect", "connectMs"],
      ["TLS", "tlsMs"],
      ["First byte", "firstByteMs"],
      ["Download", "downloadMs"],
    ] as const;
    const grew = phases
      .map(([label, key]) => ({ label, now: http.timings?.[key] ?? 0, before: http.timingsBefore?.[key] ?? 0 }))
      .sort((a, b) => b.now - b.before - (a.now - a.before))[0];
    if (grew && grew.now - grew.before > 50) {
      items.push({
        kind: "changed",
        text: (
          <>
            {grew.label} took <span className="tabular-nums">{ms(grew.now)}</span>, against{" "}
            <span className="tabular-nums">{ms(grew.before)}</span>.
          </>
        ),
      });
    }
    if (http.status !== http.statusBefore) {
      items.push({
        kind: "changed",
        text: (
          <>
            The response was {http.status ?? "missing"}; it was {http.statusBefore ?? "missing"} last time.
          </>
        ),
      });
    } else {
      items.push({ kind: "same", text: <>Same status, {http.status}.</> });
    }
    const changed = [...http.headersChanged, ...http.headersAdded, ...http.headersRemoved];
    items.push(
      changed.length > 0
        ? {
            kind: "changed",
            tone: "warn",
            text: (
              <>
                Headers changed: <code className="font-mono type-meta">{changed.join(", ")}</code>.
              </>
            ),
          }
        : {
            kind: "same",
            text: (
              <>
                Headers unchanged
                {http.headersVolatile.length > 0 &&
                  ` apart from ${http.headersVolatile.length} that change on every response (${http.headersVolatile.join(", ")})`}
                .
              </>
            ),
          },
    );
    items.push(
      http.bodyChanged
        ? {
            kind: "changed",
            tone: "warn",
            text: (
              <>
                The body changed: {Math.round(http.bodyBytes / 102.4) / 10} KB, was{" "}
                {Math.round(http.bodyBytesBefore / 102.4) / 10} KB.
              </>
            ),
          }
        : { kind: "same", text: <>Same body, byte for byte.</> },
    );
  }

  if (versions.now != null && versions.before != null) {
    items.push(
      versions.now === versions.before
        ? { kind: "same", text: <>The check has not been edited since the last pass (version {versions.now}).</> }
        : {
            kind: "changed",
            tone: "warn",
            text: (
              <>
                The check was edited since the last pass, from version {versions.before} to {versions.now}.
              </>
            ),
          },
    );
  }
  return items;
}
