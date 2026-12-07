import { useNavigate } from "@tanstack/react-router";
import { useState } from "react";
import { BellOff, Copy, FolderInput, MoreHorizontal, Pause, Pencil, Play, Trash2, Zap } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys } from "#/api/queries";
import type { Check } from "#/api/queries";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { MoveChecksDialog } from "#/components/app/check-move";
import { ConfirmDialog } from "#/components/app/dialog";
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
  const params = { path: { org, project: check.projectSlug, id: check.id } };
  const invalidates = [keys.checks(org), [...keys.org(org), "overview"]];
  const runNow = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/checks/{id}/run", { params, body: {} })),
    {
      success: (queued) => `Queued ${queued.jobs.length} run${queued.jobs.length === 1 ? "" : "s"}`,
    },
  );
  const toggle = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/checks/{id}", { params, body: { enabled: !check.enabled } }),
      ),
    { success: check.enabled ? "Paused" : "Resumed", invalidates },
  );
  const duplicate = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/checks/{id}/duplicate", { params })),
    {
      success: (copy) => `${copy.name} created, paused`,
      invalidates,
    },
  );
  const muteRequest = (body: Mute | { until: null }) =>
    unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/checks/{id}/mute", { params, body }));
  const mute = useAction(muteRequest, { success: "Alert settings saved", invalidates });
  // The dialog's own save, so its failure shows in the dialog.
  const muteFromDialog = useAction(muteRequest, { success: "Alert settings saved", invalidates, inline: true });
  const remove = useAction(() => unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}/checks/{id}", { params })), {
    success: "Check deleted",
    invalidates,
    inline: true,
  });
  return { runNow, toggle, mute, muteFromDialog, remove, duplicate };
}

/** Hover quick actions (Run now, Pause/Resume) beside the row menu. */
export function CheckRowActions({ org, check }: { org: string; check: Check }) {
  const { runNow, toggle } = useCheckActions(org, check);
  const can = useRights(org);
  const run = check.kind !== "heartbeat" && can.project(check.projectId, "checks.run");
  const edit = can.project(check.projectId, "checks.edit");
  if (!run && !edit) return null;
  return (
    <div className="flex items-center justify-end gap-0.5">
      <div className="flex items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100 [tr:hover_&]:opacity-100 [tr:focus-within_&]:opacity-100 [@media(hover:none)]:opacity-100">
        {run && (
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={`Run ${check.name} now`}
            title="Run now"
            disabled={runNow.isPending}
            className="text-muted-foreground hover:text-foreground"
            onClick={(event) => {
              event.stopPropagation();
              runNow.mutate(undefined);
            }}
          >
            <Zap />
          </Button>
        )}
        {edit && (
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={`${check.enabled ? "Pause" : "Resume"} ${check.name}`}
            title={check.enabled ? "Pause" : "Resume"}
            disabled={toggle.isPending}
            className="text-muted-foreground hover:text-foreground"
            onClick={(event) => {
              event.stopPropagation();
              toggle.mutate(undefined);
            }}
          >
            {check.enabled ? <Pause /> : <Play />}
          </Button>
        )}
      </div>
      <CheckMenu org={org} check={check} />
    </div>
  );
}

export function CheckMenu({
  org,
  check,
  onDeleted,
  onMoved,
}: {
  org: string;
  check: Check;
  onDeleted?: () => void;
  /** After it moved, with the slug of the project it is in now. */
  onMoved?: (project: string) => void;
}) {
  const { runNow, muteFromDialog, remove } = useCheckActions(org, check);
  const [confirm, setConfirm] = useState(false);
  const [muting, setMuting] = useState(false);
  const [moving, setMoving] = useState(false);
  const muted = check.mutedUntil && new Date(check.mutedUntil) > new Date();
  const can = useRights(org);
  const run = check.kind !== "heartbeat" && can.project(check.projectId, "checks.run");
  const edit = can.project(check.projectId, "checks.edit");
  if (!run && !edit) return null;
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label="Actions" onClick={(event) => event.stopPropagation()}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" onClick={(event) => event.stopPropagation()}>
          {run && (
            <DropdownMenuItem onSelect={() => runNow.mutate(undefined)}>
              <Zap /> Run now
            </DropdownMenuItem>
          )}
          {edit && (
            <CheckEditItems
              org={org}
              check={check}
              muted={Boolean(muted)}
              onMute={() => setMuting(true)}
              onMove={() => setMoving(true)}
              onDelete={() => setConfirm(true)}
            />
          )}
        </DropdownMenuContent>
      </DropdownMenu>
      <MuteDialog
        open={muting}
        onOpenChange={setMuting}
        subject={check.name}
        onMute={(body) => muteFromDialog.mutateAsync(body)}
      />
      <MoveChecksDialog
        org={org}
        project={check.projectSlug}
        checks={[check]}
        open={moving}
        onOpenChange={setMoving}
        onMoved={(plan) => onMoved?.(plan.to)}
      />
      <ConfirmDialog
        open={confirm}
        onOpenChange={setConfirm}
        title={`Delete ${check.name}?`}
        description="Its runs, artifacts and incidents are deleted with it. This cannot be undone."
        action="Delete check"
        onConfirm={async () => {
          await remove.mutateAsync(undefined);
          onDeleted?.();
        }}
      />
    </>
  );
}

/** The menu's entries for changing the check, for a caller who may. */
function CheckEditItems({
  org,
  check,
  muted,
  onMute,
  onMove,
  onDelete,
}: {
  org: string;
  check: Check;
  muted: boolean;
  onMute: () => void;
  onMove: () => void;
  onDelete: () => void;
}) {
  const navigate = useNavigate();
  const project = check.projectSlug;
  const { toggle, mute, duplicate } = useCheckActions(org, check);
  return (
    <>
      <DropdownMenuItem
        onSelect={() =>
          navigate({ to: "/$org/$project/checks/$checkId/edit", params: { org, project, checkId: check.id } })
        }
      >
        <Pencil /> Edit
      </DropdownMenuItem>
      <DropdownMenuItem
        onSelect={() =>
          duplicate.mutate(undefined, {
            onSuccess: (copy) =>
              void navigate({ to: "/$org/$project/checks/$checkId/edit", params: { org, project, checkId: copy.id } }),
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
        <DropdownMenuItem onSelect={onMute}>
          <BellOff /> Mute alerts…
        </DropdownMenuItem>
      )}
      <DropdownMenuItem onSelect={onMove}>
        <FolderInput /> Move to project…
      </DropdownMenuItem>
      <DropdownMenuSeparator />
      <DropdownMenuItem variant="destructive" onSelect={onDelete}>
        <Trash2 /> Delete
      </DropdownMenuItem>
    </>
  );
}
