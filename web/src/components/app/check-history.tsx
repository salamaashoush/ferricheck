import { useQuery } from "@tanstack/react-query";
import { GitCompare, History, RotateCcw } from "lucide-react";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checkVersionsQuery, keys } from "#/api/queries";
import type { Check } from "#/api/queries";
import { CodeDiff } from "#/components/app/code/code-diff";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Skeleton } from "#/components/ui/skeleton";

type Version = Schemas["CheckVersion"];
type Definition = Record<string, unknown>;

const LABELS: Record<string, string> = {
  name: "name",
  projectId: "project",
  environmentId: "environment",
  variables: "variables",
  intervalSeconds: "schedule",
  timeoutMs: "timeout",
  retries: "retries",
  degradedMs: "degraded threshold",
  failureThreshold: "incident threshold",
  recoveryThreshold: "recovery threshold",
  tags: "tags",
  locations: "locations",
};

/** What a field held in versions saved before it existed. */
const ABSENT: Definition = { environmentId: null, variables: {} };

/** What changed from `before` to `after`, as a short list of field names. */
function changes(before: Definition | undefined, after: Definition): string[] {
  if (!before) return ["created"];
  const changed: string[] = [];
  for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
    if (JSON.stringify(before[key] ?? ABSENT[key]) === JSON.stringify(after[key] ?? ABSENT[key])) continue;
    if (key === "config") {
      const a = (before.config ?? {}) as Definition;
      const b = (after.config ?? {}) as Definition;
      for (const field of new Set([...Object.keys(a), ...Object.keys(b)]))
        if (JSON.stringify(a[field]) !== JSON.stringify(b[field])) changed.push(field);
    } else if (key === "enabled") {
      changed.push(after.enabled ? "resumed" : "paused");
    } else {
      changed.push(LABELS[key] ?? key);
    }
  }
  return changed.length > 0 ? changed : ["nothing visible"];
}

const pretty = (definition: unknown) => JSON.stringify(definition, null, 2);

/** Every saved definition of the check, to compare with the current one and restore. */
export function CheckHistory({ org, check }: { org: string; check: Check }) {
  const { data: versions, isPending, error } = useQuery(checkVersionsQuery(org, check.id));
  const [comparing, setComparing] = useState<Version>();
  const [restoring, setRestoring] = useState<Version>();
  const restore = useAction(
    (version: Version) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/checks/{id}", {
          params: { path: { org, id: check.id } },
          body: { ...(version.definition as Schemas["CheckInput"]), version: check.version },
        }),
      ),
    {
      success: (saved) => `Restored as version ${saved.version}`,
      invalidates: [keys.check(org, check.id), keys.checks(org)],
    },
  );

  if (isPending) return <Skeleton className="h-32 w-full" />;
  if (error || !versions) return <p className="text-muted-foreground">Couldn't load the history: {error?.message}</p>;
  if (versions.length === 0) {
    return (
      <Panel>
        <EmptyState icon={History} title="No history yet" description="Each save from now on is kept here." />
      </Panel>
    );
  }
  const current = versions[0];
  return (
    <>
      <Panel>
        <ol className="divide-y">
          {versions.map((version, index) => {
            const previous = versions[index + 1];
            const isCurrent = version.version === check.version;
            return (
              <li key={version.version} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-4 py-2.5">
                <span className="w-10 font-mono type-meta tabular-nums text-faint">v{version.version}</span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate">
                    {changes(previous?.definition as Definition | undefined, version.definition as Definition).join(
                      ", ",
                    )}
                  </span>
                  <span className="type-meta text-faint">
                    <Timestamp iso={version.createdAt} />
                    {version.actorName && ` by ${version.actorName}`}
                    {version.actorKey && ` with the key ${version.actorKey}`}
                  </span>
                </span>
                {isCurrent ? (
                  <span className="type-label text-faint">Current</span>
                ) : (
                  <span className="flex gap-1">
                    <Button variant="ghost" size="sm" onClick={() => setComparing(version)}>
                      <GitCompare /> Compare
                    </Button>
                    <Button variant="ghost" size="sm" onClick={() => setRestoring(version)}>
                      <RotateCcw /> Restore
                    </Button>
                  </span>
                )}
              </li>
            );
          })}
        </ol>
      </Panel>

      <Dialog open={Boolean(comparing)} onOpenChange={(open) => !open && setComparing(undefined)}>
        <DialogContent className="sm:max-w-5xl">
          <DialogHeader>
            <DialogTitle>
              Version {comparing?.version} and the current version {current.version}
            </DialogTitle>
            <DialogDescription>The older definition on the left.</DialogDescription>
          </DialogHeader>
          {comparing && (
            <CodeDiff
              before={pretty(comparing.definition)}
              after={pretty(current.definition)}
              language="json"
              className="max-h-[65vh]"
            />
          )}
        </DialogContent>
      </Dialog>

      <AlertDialog open={Boolean(restoring)} onOpenChange={(open) => !open && setRestoring(undefined)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Restore version {restoring?.version}?</AlertDialogTitle>
            <AlertDialogDescription>
              It is saved as a new version, so the current definition stays in the history and can be restored in turn.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction onClick={() => restoring && restore.mutate(restoring)}>Restore</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
