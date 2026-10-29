import { useState } from "react";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { SegmentedControl } from "#/components/app/toolbar";
import { Field, FieldLabel } from "#/components/ui/field";
import { Textarea } from "#/components/ui/textarea";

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
  onMute,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  subject: string;
  /** Saves the mute; a rejection stays in the dialog. */
  onMute: (mute: Mute) => Promise<unknown>;
}) {
  const [hours, setHours] = useState<Hours>("4");
  const [reason, setReason] = useState("");
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setHours("4");
          setReason("");
        }
      }}
      title={`Mute alerts for ${subject}`}
      description="It keeps running and recording; nobody is notified until the mute ends."
      submitLabel="Mute alerts"
      errorTitle="Alerts not muted"
      onSubmit={() =>
        onMute({
          until: new Date(Date.now() + Number(hours) * 3_600_000).toISOString(),
          reason: reason.trim() || null,
        })
      }
    >
      <Field>
        <FieldLabel>For</FieldLabel>
        <SegmentedControl label="Mute for" size="sm" value={hours} onChange={setHours} items={[...DURATIONS]} />
      </Field>
      <Field>
        <FieldLabel htmlFor="mute-reason">Reason</FieldLabel>
        <DialogField name="reason" description="Shown on the check while it is muted, with your name.">
          {(error) => (
            <Textarea
              id="mute-reason"
              maxLength={280}
              placeholder="The sandbox it depends on flaps; the payments team is on it"
              value={reason}
              onChange={(event) => setReason(event.target.value)}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}
