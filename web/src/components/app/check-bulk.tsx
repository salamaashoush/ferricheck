import { useState } from "react";
import { BellOff, FolderInput, Pause, Play, Tag, Trash2, Zap } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import type { Check } from "#/api/queries";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { MoveChecksDialog } from "#/components/app/check-move";
import { SelectionBar } from "#/components/app/data-table";
import { ConfirmDialog } from "#/components/app/dialog";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Input } from "#/components/ui/input";
import { MuteDialog } from "#/components/app/mute-dialog";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";

type Action = Schemas["BulkAction"];
type Request = { action: Action; tags?: string[]; until?: string; reason?: string | null };
type Result = Schemas["BulkResult"];

function plural(n: number, noun: string) {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

/** Actions on the selected checks, shown while any are selected, each where the caller may take it. */
export function CheckBulkBar({
  org,
  project,
  checks,
  onClear,
}: {
  org: string;
  project: string;
  checks: Check[];
  onClear: () => void;
}) {
  const ids = checks.map((check) => check.id);
  const can = useRights(org);
  const edit = can.project(project, "checks.edit");
  const runs = can.project(project, "checks.run");
  const [confirm, setConfirm] = useState(false);
  const [muting, setMuting] = useState(false);
  const [moving, setMoving] = useState(false);
  const [tag, setTag] = useState("");
  const request = (body: Request) =>
    unwrap(
      api.POST("/api/v1/orgs/{org}/projects/{project}/checks/bulk", {
        params: { path: { org, project } },
        body: { ids, tags: [], ...body },
      }),
    );
  const success = (result: Result) =>
    result.jobs.length > 0
      ? `Queued ${plural(result.jobs.length, "run")}`
      : result.checks.length === 0
        ? "Nothing to change"
        : `Updated ${plural(result.checks.length, "check")}`;
  const invalidates = [keys.checks(org)];
  const run = useAction(request, { success, invalidates });
  // What a dialog asks for, so its failure shows in the dialog.
  const runFromDialog = useAction(request, { success, invalidates, inline: true });
  const act = (body: Request, then?: () => void) => run.mutate(body, { onSuccess: then });
  const busy = run.isPending || runFromDialog.isPending;
  return (
    <SelectionBar label="Selected checks" count={ids.length} noun={["check", "checks"]} onClear={onClear}>
      {runs && (
        <Button size="sm" variant="outline" disabled={busy} onClick={() => act({ action: "run" })}>
          <Zap /> Run now
        </Button>
      )}
      {edit && (
        <>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => act({ action: "pause" })}>
            <Pause /> Pause
          </Button>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => act({ action: "resume" })}>
            <Play /> Resume
          </Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button size="sm" variant="outline" disabled={busy}>
                <BellOff /> Mute
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="start">
              <DropdownMenuItem onSelect={() => setMuting(true)}>Mute…</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => act({ action: "unmute" })}>Unmute</DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
          <Popover>
            <PopoverTrigger asChild>
              <Button size="sm" variant="outline" disabled={busy}>
                <Tag /> Tag
              </Button>
            </PopoverTrigger>
            <PopoverContent align="start" className="w-72">
              <form
                className="flex flex-col gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  const tags = tag
                    .split(",")
                    .map((t) => t.trim())
                    .filter(Boolean);
                  if (tags.length > 0) act({ action: "add_tags", tags }, () => setTag(""));
                }}
              >
                <Input
                  aria-label="Tags"
                  placeholder="smoke, checkout"
                  value={tag}
                  onChange={(event) => setTag(event.target.value)}
                  autoFocus
                />
                <div className="flex justify-end gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant="ghost"
                    disabled={!tag.trim()}
                    onClick={() => {
                      const tags = tag
                        .split(",")
                        .map((t) => t.trim())
                        .filter(Boolean);
                      act({ action: "remove_tags", tags }, () => setTag(""));
                    }}
                  >
                    Remove
                  </Button>
                  <Button type="submit" size="sm" disabled={!tag.trim()}>
                    Add
                  </Button>
                </div>
              </form>
            </PopoverContent>
          </Popover>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => setMoving(true)}>
            <FolderInput /> Move…
          </Button>
          <Button size="sm" variant="outline" disabled={busy} onClick={() => setConfirm(true)}>
            <Trash2 /> Delete
          </Button>
          <MoveChecksDialog
            org={org}
            project={project}
            checks={checks}
            open={moving}
            onOpenChange={setMoving}
            onMoved={onClear}
          />
          <MuteDialog
            open={muting}
            onOpenChange={setMuting}
            subject={plural(ids.length, "check")}
            onMute={(mute) => runFromDialog.mutateAsync({ action: "mute", ...mute })}
          />
          <ConfirmDialog
            open={confirm}
            onOpenChange={setConfirm}
            title={`Delete ${plural(ids.length, "check")}?`}
            description="Their runs, artifacts and incidents are deleted with them. This cannot be undone."
            action={`Delete ${plural(ids.length, "check")}`}
            onConfirm={async () => {
              await runFromDialog.mutateAsync({ action: "delete" });
              onClear();
            }}
          />
        </>
      )}
    </SelectionBar>
  );
}
