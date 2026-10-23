import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { BellOff, Copy, MoreHorizontal, Pause, Pencil, Play, Trash2, Zap } from "lucide-react";
import { api, unwrap } from "#/api/client";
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
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { MuteDialog } from "#/components/app/mute-dialog";
import type { Mute } from "#/components/app/mute-dialog";

export function useCheckActions(org: string, check: Check) {
  const params = { path: { org, id: check.id } };
  const invalidates = [keys.checks(org)];
  const runNow = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/checks/{id}/run", { params, body: {} })), {
    success: (queued) => `Queued ${queued.jobs.length} run${queued.jobs.length === 1 ? "" : "s"}`,
  });
  const toggle = useAction(
    () => unwrap(api.PATCH("/api/v1/orgs/{org}/checks/{id}", { params, body: { enabled: !check.enabled } })),
    { success: check.enabled ? "Paused" : "Resumed", invalidates },
  );
  const duplicate = useAction(() => unwrap(api.POST("/api/v1/orgs/{org}/checks/{id}/duplicate", { params })), {
    success: (copy) => `Created ${copy.name}, paused`,
    invalidates,
  });
  const muteRequest = (body: Mute | { until: null }) =>
    unwrap(api.POST("/api/v1/orgs/{org}/checks/{id}/mute", { params, body }));
  const mute = useAction(muteRequest, { success: "Alert settings saved", invalidates });
  // The dialog's own save, so its failure shows in the dialog.
  const muteFromDialog = useAction(muteRequest, { success: "Alert settings saved", invalidates, inline: true });
  const remove = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/checks/{id}", { params })), {
    success: "Check deleted",
    invalidates,
  });
  return { runNow, toggle, mute, muteFromDialog, remove, duplicate };
}

export function CheckMenu({ org, check, onDeleted }: { org: string; check: Check; onDeleted?: () => void }) {
  const navigate = useNavigate();
  const { runNow, toggle, mute, muteFromDialog, remove, duplicate } = useCheckActions(org, check);
  const [confirm, setConfirm] = useState(false);
  const [muting, setMuting] = useState(false);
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
          <DropdownMenuItem
            onSelect={() =>
              duplicate.mutate(undefined, {
                onSuccess: (copy) =>
                  void navigate({ to: "/$org/checks/$checkId/edit", params: { org, checkId: copy.id } }),
              })
            }
          >
            <Copy /> Duplicate
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => toggle.mutate(undefined)}>
            {check.enabled ? <Pause /> : <Play />} {check.enabled ? "Pause" : "Resume"}
          </DropdownMenuItem>
          {muted ? (
            <DropdownMenuItem onSelect={() => mute.mutate({ until: null })}>
              <BellOff /> Unmute alerts
            </DropdownMenuItem>
          ) : (
            <DropdownMenuItem
              onSelect={() => {
                muteFromDialog.reset();
                setMuting(true);
              }}
            >
              <BellOff /> Mute alerts…
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setConfirm(true)}>
            <Trash2 /> Delete
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <MuteDialog
        open={muting}
        onOpenChange={setMuting}
        subject={check.name}
        busy={muteFromDialog.isPending}
        error={muteFromDialog.error}
        onMute={(body) => muteFromDialog.mutate(body, { onSuccess: () => setMuting(false) })}
      />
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
              variant="destructive"
              onClick={() => remove.mutate(undefined, { onSuccess: () => onDeleted?.() })}
            >
              Delete check
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
