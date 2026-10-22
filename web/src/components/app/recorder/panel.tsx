import { useEffect, useMemo, useRef } from "react";
import { Eye, Heading, Link2, ListVideo, TextCursorInput, Type } from "lucide-react";
import { cn } from "cn";
import { highlight } from "#/components/app/code/highlight";
import { EmptyState } from "#/components/app/empty-state";
import type { Command } from "#/components/app/recorder/input";
import type { RecordedStep, RecorderMode } from "#/components/app/recorder/socket";
import { SegmentedControl } from "#/components/app/toolbar";
import { Button } from "#/components/ui/button";

const ASSERTIONS: { mode: RecorderMode; label: string; icon: typeof Eye }[] = [
  { mode: "assertingVisibility", label: "Visible", icon: Eye },
  { mode: "assertingText", label: "Text", icon: Type },
  { mode: "assertingValue", label: "Value", icon: TextCursorInput },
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
    <div className="flex flex-col gap-3">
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
      <div>
        <p className="mb-1.5 type-label text-faint">Assert</p>
        <div className="grid grid-cols-3 gap-2">
          {ASSERTIONS.map(({ mode: target, label, icon: Icon }) => (
            <Button
              key={target}
              type="button"
              size="sm"
              variant={mode === target ? "secondary" : "outline"}
              aria-pressed={mode === target}
              disabled={disabled}
              onClick={() => send({ type: "mode", mode: mode === target ? "recording" : target })}
            >
              <Icon /> {label}
            </Button>
          ))}
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={disabled}
            onClick={() => send({ type: "assert", kind: "url" })}
          >
            <Link2 /> URL
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={disabled}
            onClick={() => send({ type: "assert", kind: "title" })}
          >
            <Heading /> Title
          </Button>
        </div>
      </div>
    </div>
  );
}

function StepCode({ code }: { code: string }) {
  const content = useMemo(() => highlight(code, "typescript"), [code]);
  return <code className="block font-mono type-meta break-all whitespace-pre-wrap">{content}</code>;
}

/** The steps recorded so far, newest kept in view. */
export function StepList({ steps }: { steps: RecordedStep[] }) {
  const end = useRef<HTMLLIElement>(null);
  useEffect(() => {
    end.current?.scrollIntoView({ block: "nearest" });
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
    <ol aria-label="Recorded steps" className="max-h-[28rem] overflow-y-auto rounded-lg border bg-card">
      {steps.map((step, index) => (
        <li
          key={index}
          ref={index === steps.length - 1 ? end : undefined}
          className={cn("flex gap-3 px-3 py-2", index > 0 && "border-t")}
        >
          <span className="w-5 shrink-0 text-right type-meta text-faint tabular-nums">{index + 1}</span>
          <StepCode code={step.code} />
        </li>
      ))}
    </ol>
  );
}
