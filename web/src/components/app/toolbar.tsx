import { Search, X } from "lucide-react";
import { useEffect, useRef } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { DOT } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "#/components/ui/input-group";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";

/** The row above a list: search, filters, then anything aligned to the end. */
export function Toolbar({ children, end }: { children: ReactNode; end?: ReactNode }) {
  return (
    <div className="mb-3 flex flex-wrap items-center gap-2">
      {children}
      {end && <div className="ml-auto flex flex-wrap items-center gap-2">{end}</div>}
    </div>
  );
}

/** List search; `/` focuses it from anywhere on the page. */
export function SearchField({
  value,
  onChange,
  placeholder,
  label = "Search",
}: {
  value: string;
  onChange: (value: string) => void;
  placeholder: string;
  label?: string;
}) {
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (event.key !== "/" || target?.closest("input, textarea, select, [contenteditable]")) return;
      event.preventDefault();
      input.current?.focus();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  return (
    <InputGroup className="w-full min-w-40 sm:w-64">
      <InputGroupAddon>
        <Search />
      </InputGroupAddon>
      <InputGroupInput
        ref={input}
        aria-label={label}
        placeholder={placeholder}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => event.key === "Escape" && onChange("")}
      />
      {value && (
        <InputGroupAddon align="inline-end">
          <InputGroupButton size="icon-xs" aria-label="Clear search" onClick={() => onChange("")}>
            <X />
          </InputGroupButton>
        </InputGroupAddon>
      )}
    </InputGroup>
  );
}

export type Segment<T extends string> = {
  value: T;
  label: string;
  count?: number;
  /** Puts a status dot before the label. */
  tone?: Tone;
};

/**
 * Mutually exclusive choices: a status subset, a time range, a view. Always
 * one selected; the same height as the inputs beside it.
 */
export function SegmentedControl<T extends string>({
  label,
  items,
  value,
  onChange,
  size = "default",
}: {
  label: string;
  items: Segment<T>[];
  value: T;
  onChange: (value: T) => void;
  size?: "default" | "sm";
}) {
  return (
    <div className="max-w-full shrink-0 overflow-x-auto">
      <ToggleGroup
        type="single"
        variant="outline"
        size={size}
        aria-label={label}
        value={value}
        onValueChange={(next) => next && onChange(next as T)}
      >
        {items.map((item) => (
          <SegmentItem key={item.value} item={item} size={size} />
        ))}
      </ToggleGroup>
    </div>
  );
}

function SegmentItem<T extends string>({ item, size }: { item: Segment<T>; size: "default" | "sm" }) {
  return (
    <ToggleGroupItem
      value={item.value}
      className={cn("gap-1.5 px-3 text-muted-foreground data-[state=on]:text-foreground", size === "sm" && "px-2.5")}
    >
      {item.tone && <span aria-hidden className={cn("size-1.5 rounded-full", DOT[item.tone])} />}
      {item.label}
      {item.count !== undefined && <span className="text-faint tabular-nums">{item.count}</span>}
    </ToggleGroupItem>
  );
}

/**
 * The same control where several choices may be pressed at once, such as
 * the browsers a check runs on. At least one always stays pressed.
 */
export function MultiSegmentedControl<T extends string>({
  label,
  items,
  value,
  onChange,
  size = "default",
  invalid,
}: {
  label: string;
  items: Segment<T>[];
  value: T[];
  onChange: (value: T[]) => void;
  size?: "default" | "sm";
  invalid?: boolean;
}) {
  return (
    <div className="max-w-full overflow-x-auto">
      <ToggleGroup
        type="multiple"
        variant="outline"
        size={size}
        aria-label={label}
        aria-invalid={invalid || undefined}
        value={value}
        onValueChange={(next) => {
          if (next.length === 0) return;
          // Keep the items' own order, whatever order they were pressed in.
          onChange(items.map((item) => item.value).filter((item) => next.includes(item)));
        }}
      >
        {items.map((item) => (
          <SegmentItem key={item.value} item={item} size={size} />
        ))}
      </ToggleGroup>
    </div>
  );
}
