import { useState } from "react";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "#/components/ui/dialog";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Textarea } from "#/components/ui/textarea";
import { ActionError } from "#/components/app/inline-alert";

const DURATIONS = [
  { value: "1", label: "1 hour" },
  { value: "4", label: "4 hours" },
  { value: "24", label: "1 day" },
  { value: "168", label: "1 week" },
] as const;

type Hours = (typeof DURATIONS)[number]["value"];

export type Mute = { until: string; reason: string | null };

/**
 * Mutes alerts for a while with a reason, so a quarantined check says who
 * silenced it and why instead of going quietly dark.
 */
export function MuteDialog({
  open,
  onOpenChange,
  subject,
  busy,
  error,
  onMute,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  subject: string;
  busy?: boolean;
  /** The last attempt's failure, shown in the dialog. */
  error?: unknown;
  onMute: (mute: Mute) => void;
}) {
  const [hours, setHours] = useState<Hours>("4");
  const [reason, setReason] = useState("");
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            onMute({
              until: new Date(Date.now() + Number(hours) * 3_600_000).toISOString(),
              reason: reason.trim() || null,
            });
          }}
        >
          <DialogHeader>
            <DialogTitle>Mute alerts for {subject}</DialogTitle>
            <DialogDescription>
              It keeps running and recording; nobody is notified until the mute ends.
            </DialogDescription>
          </DialogHeader>
          <ActionError action={{ error }} title="Alerts not muted" className="mt-5" />
          <FieldGroup className="mt-5">
            <Field>
              <FieldLabel>For</FieldLabel>
              <SegmentedControl label="Mute for" size="sm" value={hours} onChange={setHours} items={[...DURATIONS]} />
            </Field>
            <Field>
              <FieldLabel htmlFor="mute-reason">Reason</FieldLabel>
              <Textarea
                id="mute-reason"
                maxLength={280}
                placeholder="The sandbox it depends on flaps; the payments team is on it"
                value={reason}
                onChange={(event) => setReason(event.target.value)}
              />
              <FieldDescription>Shown on the check while it is muted, with your name.</FieldDescription>
            </Field>
          </FieldGroup>
          <DialogFooter className="mt-6">
            <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" disabled={busy}>
              Mute alerts
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
