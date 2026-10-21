import { useState } from "react";
import { BellOff, Pause, Play, Tag, Trash2, X, Zap } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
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
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Input } from "#/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";

type Action = Schemas["BulkAction"];

const MUTES = [
  { label: "1 hour", hours: 1 },
  { label: "4 hours", hours: 4 },
  { label: "1 day", hours: 24 },
  { label: "1 week", hours: 168 },
];

function plural(n: number, noun: string) {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

/** Actions on the selected checks, shown while any are selected. */
export function CheckBulkBar({ org, ids, onClear }: { org: string; ids: string[]; onClear: () => void }) {
  const [confirm, setConfirm] = useState(false);
  const [tag, setTag] = useState("");
  const run = useAction(
    (body: { action: Action; tags?: string[]; until?: string }) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/checks/bulk", { params: { path: { org } }, body: { ids, tags: [], ...body } }),
      ),
    {
      success: (result) =>
        result.jobs.length > 0
          ? `Queued ${plural(result.jobs.length, "run")}`
          : result.checks.length === 0
            ? "Nothing to change"
            : `Updated ${plural(result.checks.length, "check")}`,
      invalidates: [keys.checks(org)],
    },
  );
  const act = (body: { action: Action; tags?: string[]; until?: string }, then?: () => void) =>
    run.mutate(body, { onSuccess: then });
  const busy = run.isPending;
  return (
    <div
      role="toolbar"
      aria-label="Selected checks"
      className="mb-3 flex flex-wrap items-center gap-2 rounded-lg border bg-card px-3 py-2"
    >
      <span className="mr-1 font-medium tabular-nums">{plural(ids.length, "check")} selected</span>
      <Button size="sm" variant="outline" disabled={busy} onClick={() => act({ action: "run" })}>
        <Zap /> Run now
      </Button>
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
          {MUTES.map((option) => (
            <DropdownMenuItem
              key={option.hours}
              onSelect={() =>
                act({ action: "mute", until: new Date(Date.now() + option.hours * 3_600_000).toISOString() })
              }
            >
              For {option.label}
            </DropdownMenuItem>
          ))}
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
      <Button size="sm" variant="outline" disabled={busy} onClick={() => setConfirm(true)}>
        <Trash2 /> Delete
      </Button>
      <Button size="sm" variant="ghost" className="ml-auto" onClick={onClear}>
        <X /> Clear
      </Button>
      <AlertDialog open={confirm} onOpenChange={setConfirm}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {plural(ids.length, "check")}?</AlertDialogTitle>
            <AlertDialogDescription>
              Their runs, artifacts and incidents are deleted with them. This cannot be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={() => act({ action: "delete" }, onClear)}>
              Delete {plural(ids.length, "check")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
