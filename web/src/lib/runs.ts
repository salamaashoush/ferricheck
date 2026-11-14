import type { Schemas } from "#/api/client";

const UNJUDGED = new Set(["platform", "tunnel_offline", "configuration"]);

/**
 * A run's status as shown: an error the platform caused (a runner lost, a job
 * it could not prepare), a tunnel with no agent, or a value nothing defines
 * reads as not judged, since it never counts against the check.
 */
export function runStatus(run: { status: string; errorCause?: string | null }): string {
  return run.status === "error" && UNJUDGED.has(run.errorCause ?? "") ? "not_judged" : run.status;
}

/** What an artifact holds, from its kind or, on older runs, its content type. */
export function artifactKind(artifact: Schemas["Artifact"]): string {
  if (artifact.kind) return artifact.kind;
  if (artifact.contentType === "application/zip") return "trace";
  if (artifact.contentType.startsWith("video/")) return "video";
  if (artifact.contentType.startsWith("image/")) return "screenshot";
  return "log";
}
