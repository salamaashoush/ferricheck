import { useEffect, useMemo, useRef } from "react";
import type { ReactNode } from "react";
import { ListVideo } from "lucide-react";
import { cn } from "cn";
import { highlight } from "#/components/app/code/highlight";
import { Truncate } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import type { Command } from "#/components/app/recorder/input";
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

function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex min-h-11 items-center gap-3 px-3">
      <span className="w-14 shrink-0 type-label text-faint">{label}</span>
      <div className="flex min-w-0 flex-1 gap-1.5">{children}</div>
    </div>
  );
}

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
    <Panel className="divide-y">
      <Row label="Mode">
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
      </Row>
      <Row label="Element">
        {ASSERTIONS.map(({ mode: target, label }) => (
          <Button
            key={target}
            type="button"
            size="sm"
            variant={mode === target ? "secondary" : "outline"}
            aria-pressed={mode === target}
            disabled={disabled}
            className="flex-1"
            onClick={() => send({ type: "mode", mode: mode === target ? "recording" : target })}
          >
            {label}
          </Button>
        ))}
      </Row>
      <Row label="Page">
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={disabled}
          className="flex-1"
          onClick={() => send({ type: "assert", kind: "url" })}
        >
          URL
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={disabled}
          className="flex-1"
          onClick={() => send({ type: "assert", kind: "title" })}
        >
          Title
        </Button>
      </Row>
    </Panel>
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
export function StepList({ steps }: { steps: RecordedStep[] }) {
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
    <ol ref={list} aria-label="Recorded steps" className="max-h-[28rem] overflow-y-auto rounded-lg border bg-card">
      {steps.map((step, index) => (
        <li key={index} className={cn("flex h-11 items-center gap-3 px-3", index > 0 && "border-t")}>
          <span className="w-5 shrink-0 text-right type-meta text-faint tabular-nums">{index + 1}</span>
          <StepCode code={step.code} />
        </li>
      ))}
    </ol>
  );
}
