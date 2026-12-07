import { useEffect, useMemo, useRef, useState } from "react";
import { ListVideo } from "lucide-react";
import { toast } from "sonner";
import { cn } from "cn";
import { highlight } from "#/components/app/code/highlight";
import { Truncate } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import type { Command } from "#/components/app/recorder/input";
import { TreatAsSecretButton, TreatAsSecretDialog, fieldOf, typesAValue } from "#/components/app/recorder/secrets";
import type { RecordedStep, RecorderMode } from "#/components/app/recorder/socket";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";

const ASSERTIONS: { mode: RecorderMode; label: string }[] = [
  { mode: "assertingVisibility", label: "Visible" },
  { mode: "assertingText", label: "Text" },
  { mode: "assertingValue", label: "Value" },
];

/** What a click on the page does in each mode, for the person about to click. */
export const MODE_HINT: Partial<Record<RecorderMode, string>> = {
  assertingVisibility: "Click an element to assert it is visible.",
  assertingText: "Click an element to assert its text.",
  assertingValue: "Click a field to assert its value.",
  none: "Paused: what you do on the page is not recorded.",
};

export function RecorderControls({
  mode,
  send,
  disabled,
}: {
  mode: RecorderMode;
  send: (command: Command) => void;
  disabled: boolean;
}) {
  const recording = mode === "none" ? "none" : "recording";
  return (
    <div
      role="toolbar"
      aria-label="Recorder controls"
      className="flex flex-wrap items-center gap-x-3 gap-y-1.5 rounded-lg border bg-card px-2.5 py-1.5"
    >
      <div className="flex items-center gap-2">
        <span
          className={cn(
            "size-2 shrink-0 rounded-full",
            recording === "recording" ? "animate-pulse bg-bad" : "bg-muted-foreground/40",
          )}
          aria-hidden
        />
        <SegmentedControl
          label="Recorder"
          size="sm"
          value={recording}
          onChange={(next) => send({ type: "mode", mode: next })}
          items={[
            { value: "recording", label: "Recording" },
            { value: "none", label: "Paused" },
          ]}
        />
      </div>

      <span className="hidden h-4 w-px bg-border sm:block" aria-hidden />

      <div className="flex flex-wrap items-center gap-1">
        <span className="mr-1 type-label text-faint">Assert</span>
        {ASSERTIONS.map(({ mode: target, label }) => (
          <Button
            key={target}
            type="button"
            size="sm"
            variant={mode === target ? "secondary" : "outline"}
            aria-pressed={mode === target}
            disabled={disabled}
            className="h-7 px-2.5 text-xs"
            onClick={() => send({ type: "mode", mode: mode === target ? "recording" : target })}
          >
            {label}
          </Button>
        ))}
        <span className="mx-1 h-4 w-px bg-border" aria-hidden />
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={disabled}
          className="h-7 px-2.5 text-xs"
          onClick={() => send({ type: "assert", kind: "url" })}
        >
          URL
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={disabled}
          className="h-7 px-2.5 text-xs"
          onClick={() => send({ type: "assert", kind: "title" })}
        >
          Title
        </Button>
      </div>
    </div>
  );
}

function StepCode({ code }: { code: string }) {
  const content = useMemo(() => highlight(code, "typescript"), [code]);
  return <Truncate className="flex-1 font-mono type-meta">{content}</Truncate>;
}

/**
 * The steps recorded so far, newest kept in view. Only the list scrolls:
 * moving the page would move the live view out from under the pointer of
 * the person recording.
 */
export function StepList({
  steps,
  onTreatAsSecret,
}: {
  steps: RecordedStep[];
  /** Offered on each step that typed a value, for the person in control. */
  onTreatAsSecret?: (step: number) => void;
}) {
  const list = useRef<HTMLOListElement>(null);
  useEffect(() => {
    const element = list.current;
    if (element) element.scrollTop = element.scrollHeight;
  }, [steps.length]);
  if (steps.length === 0) {
    return (
      <EmptyState
        variant="inline"
        className="rounded-lg border bg-card"
        icon={ListVideo}
        title="No steps yet"
        description="Click, type and assert on the page; each action appears here."
      />
    );
  }
  return (
    <ol ref={list} aria-label="Recorded steps" className="max-h-[24rem] overflow-y-auto rounded-lg border bg-card">
      {steps.map((step, index) => (
        <li key={index} className={cn("flex min-h-9 items-center gap-2.5 px-2.5 py-1.5", index > 0 && "border-t")}>
          <span className="w-4 shrink-0 text-right type-meta text-faint tabular-nums">{index + 1}</span>
          <StepCode code={step.code} />
          {onTreatAsSecret && typesAValue(step.action) && (
            <TreatAsSecretButton label={fieldOf(step.action)} onClick={() => onTreatAsSecret(index)} />
          )}
        </li>
      ))}
    </ol>
  );
}

/**
 * A recording's steps as they come. The person in control may treat the
 * value a step typed as a secret, which the recorder takes out of that
 * step and every later one typing it.
 */
export function LiveSteps({
  steps,
  send,
  driving,
}: {
  steps: RecordedStep[];
  send: (command: Command) => void;
  driving: boolean;
}) {
  const [step, setStep] = useState<number>();
  const field = step === undefined ? undefined : fieldOf(steps[step]?.action ?? {});
  return (
    <>
      <StepList steps={steps} onTreatAsSecret={driving ? setStep : undefined} />
      <TreatAsSecretDialog
        key={step}
        open={step !== undefined}
        onOpenChange={(open) => !open && setStep(undefined)}
        field={field}
        onKeep={(name) => {
          if (step === undefined) return;
          send({ type: "treat_as_secret", step, name });
          toast.success(`The steps read it as process.env.${name}`);
        }}
      />
    </>
  );
}
