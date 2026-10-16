import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { BellOff, MoreHorizontal, Pause, Pencil, Play, Trash2, Zap } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import type { Check } from "#/api/queries";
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
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";

const MUTES = [
  { label: "1 hour", hours: 1 },
  { label: "4 hours", hours: 4 },
  { label: "1 day", hours: 24 },
  { label: "1 week", hours: 168 },
];

/** Builds the full input a check update needs from the check as it is. */
export function inputOf(check: Check): Schemas["CheckInput"] {
  return {
    projectId: check.projectId,
    name: check.name,
    kind: check.kind,
    config: check.config,
    enabled: check.enabled,
    intervalSeconds: check.intervalSeconds,
    timeoutMs: check.timeoutMs,
    retries: check.retries,
    degradedMs: check.degradedMs ?? null,
    failureThreshold: check.failureThreshold,
    recoveryThreshold: check.recoveryThreshold,
    tags: check.tags,
    locations: check.locations,
  } as Schemas["CheckInput"];
}

export function useCheckActions(org: string, check: Check) {
  const params = { path: { org, id: check.id } };
  const invalidates = [keys.checks(org)];
  const runNow = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/checks/{id}/run", { params, body: {} })), {
    success: (queued) => `Queued ${queued.jobs.length} run${queued.jobs.length === 1 ? "" : "s"}`,
  });
  const toggle = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/checks/{id}", {
          params,
          body: { ...inputOf(check), enabled: !check.enabled },
        }),
      ),
    { success: check.enabled ? "Paused" : "Resumed", invalidates },
  );
  const mute = useAction(
    (until: string | null) => unwrap(api.POST("/api/v1/orgs/{org}/checks/{id}/mute", { params, body: { until } })),
    { success: "Alert settings saved", invalidates },
  );
  const remove = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/checks/{id}", { params })), {
    success: "Check deleted",
    invalidates,
  });
  return { runNow, toggle, mute, remove };
}

export function CheckMenu({ org, check, onDeleted }: { org: string; check: Check; onDeleted?: () => void }) {
  const navigate = useNavigate();
  const { runNow, toggle, mute, remove } = useCheckActions(org, check);
  const [confirm, setConfirm] = useState(false);
  const muted = check.mutedUntil && new Date(check.mutedUntil) > new Date();
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label="Actions" onClick={(event) => event.stopPropagation()}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" onClick={(event) => event.stopPropagation()}>
          {check.kind !== "heartbeat" && (
            <DropdownMenuItem onSelect={() => runNow.mutate(undefined)}>
              <Zap /> Run now
            </DropdownMenuItem>
          )}
          <DropdownMenuItem
            onSelect={() => navigate({ to: "/$org/checks/$checkId/edit", params: { org, checkId: check.id } })}
          >
            <Pencil /> Edit
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => toggle.mutate(undefined)}>
            {check.enabled ? <Pause /> : <Play />} {check.enabled ? "Pause" : "Resume"}
          </DropdownMenuItem>
          <DropdownMenuSub>
            <DropdownMenuSubTrigger>
              <BellOff /> {muted ? "Muted" : "Mute alerts"}
            </DropdownMenuSubTrigger>
            <DropdownMenuSubContent>
              {MUTES.map((option) => (
                <DropdownMenuItem
                  key={option.hours}
                  onSelect={() => mute.mutate(new Date(Date.now() + option.hours * 3_600_000).toISOString())}
                >
                  {option.label}
                </DropdownMenuItem>
              ))}
              {muted && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem onSelect={() => mute.mutate(null)}>Unmute</DropdownMenuItem>
                </>
              )}
            </DropdownMenuSubContent>
          </DropdownMenuSub>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setConfirm(true)}>
            <Trash2 /> Delete
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <AlertDialog open={confirm} onOpenChange={setConfirm}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {check.name}?</AlertDialogTitle>
            <AlertDialogDescription>
              Its runs, artifacts and incidents are deleted with it. This cannot be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              className="bg-destructive text-white hover:bg-destructive/90"
              onClick={() => remove.mutate(undefined, { onSuccess: () => onDeleted?.() })}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
