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

/** A suite's test is muted for days, 14 unless said otherwise. */
const TEST_DURATIONS = [
  { value: "168", label: "7 days" },
  { value: "336", label: "14 days" },
  { value: "720", label: "30 days" },
] as const;

type Hours = (typeof DURATIONS)[number]["value"] | (typeof TEST_DURATIONS)[number]["value"];

/** What is muted: a check's alerts, or a suite's test, whose failures then fail no run. */
type Kind = "alerts" | "test";

const COPY: Record<
  Kind,
  { title: (subject: string) => string; description: string; submit: string; error: string; hint: string }
> = {
  alerts: {
    title: (subject) => `Mute alerts for ${subject}`,
    description: "It keeps running and recording; nobody is notified until the mute ends.",
    submit: "Mute alerts",
    error: "Alerts not muted",
    hint: "Shown on the check while it is muted, with your name.",
  },
  test: {
    title: (subject) => `Mute ${subject}`,
    description: "It keeps running and recording its attempts; its failures fail no run until the mute ends.",
    submit: "Mute test",
    error: "Test not muted",
    hint: "Required. Shown wherever the test is muted, with your name.",
  },
};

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
  kind = "alerts",
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  subject: string;
  kind?: Kind;
  /** Saves the mute; a rejection stays in the dialog. */
  onMute: (mute: Mute) => Promise<unknown>;
}) {
  const initial: Hours = kind === "test" ? "336" : "4";
  const durations = kind === "test" ? TEST_DURATIONS : DURATIONS;
  const copy = COPY[kind];
  const [hours, setHours] = useState<Hours>(initial);
  const [reason, setReason] = useState("");
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setHours(initial);
          setReason("");
        }
      }}
      title={copy.title(subject)}
      description={copy.description}
      submitLabel={copy.submit}
      errorTitle={copy.error}
      onSubmit={() =>
        onMute({
          until: new Date(Date.now() + Number(hours) * 3_600_000).toISOString(),
          reason: reason.trim() || null,
        })
      }
    >
      <Field>
        <FieldLabel>For</FieldLabel>
        <SegmentedControl label="Mute for" size="sm" value={hours} onChange={setHours} items={[...durations]} />
      </Field>
      <Field>
        <FieldLabel htmlFor="mute-reason">Reason</FieldLabel>
        <DialogField name="reason" description={copy.hint}>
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
