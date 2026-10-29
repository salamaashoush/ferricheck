import { Calendar as CalendarIcon, Check, PlusCircle, X } from "lucide-react";
import { useState } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { Button } from "#/components/ui/button";
import { Calendar } from "#/components/ui/calendar";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "#/components/ui/command";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { Separator } from "#/components/ui/separator";

/**
 * The row over a list: the views or search first, then a chip per filter,
 * then Clear once any is set, then what belongs at the end (an export, a
 * count). It stays on one line from `md`: chips scroll sideways rather than
 * wrap, so the table never jumps when a filter is added.
 */
export function FilterBar({
  children,
  active = 0,
  onClear,
  end,
}: {
  children: ReactNode;
  /** How many filters are set; Clear shows when it is more than none. */
  active?: number;
  onClear?: () => void;
  end?: ReactNode;
}) {
  return (
    <div role="search" className="mb-3 flex flex-wrap items-center gap-2 md:flex-nowrap md:contain-inline-size">
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2 md:-m-0.5 md:flex-nowrap md:overflow-x-auto md:p-0.5">
        {children}
        {active > 0 && onClear && (
          <Button variant="ghost" className="shrink-0 text-muted-foreground" onClick={onClear}>
            Clear filters
          </Button>
        )}
      </div>
      {end && <div className="flex shrink-0 items-center gap-2">{end}</div>}
    </div>
  );
}

export type Facet<T extends string> = { value: T; label: string; count?: number; icon?: ReactNode };

/**
 * A filter on one dimension: a dashed chip naming it until a value is
 * picked, then a solid chip showing the values. Its menu lists the options
 * with counts, searchable when there are more than seven.
 */
export function FacetFilter<T extends string>({
  title,
  options,
  value,
  onChange,
  multiple = true,
}: {
  title: string;
  options: Facet<T>[];
  value: readonly T[];
  onChange: (value: T[]) => void;
  /** One value at a time, for a dimension whose values exclude each other. */
  multiple?: boolean;
}) {
  const [open, setOpen] = useState(false);
  const chosen = options.filter((option) => value.includes(option.value));
  const toggle = (option: T) => {
    if (!multiple) {
      onChange(value.includes(option) ? [] : [option]);
      setOpen(false);
      return;
    }
    onChange(value.includes(option) ? value.filter((v) => v !== option) : [...value, option]);
  };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          variant="outline"
          aria-label={chosen.length > 0 ? `${title}: ${chosen.map((c) => c.label).join(", ")}` : title}
          className={cn("shrink-0 gap-1.5 px-3", chosen.length === 0 && "border-dashed text-muted-foreground")}
        >
          {chosen.length === 0 && <PlusCircle />}
          {title}
          {chosen.length > 0 && (
            <>
              <Separator orientation="vertical" className="mx-0.5 data-[orientation=vertical]:h-4" />
              <span className="max-w-48 truncate font-normal">
                {chosen.length > 2 ? `${chosen.length} selected` : chosen.map((c) => c.label).join(", ")}
              </span>
            </>
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-60 p-0">
        <Command>
          {options.length > 7 && <CommandInput placeholder={title} />}
          <CommandList>
            <CommandEmpty>Nothing matches.</CommandEmpty>
            <CommandGroup>
              {options.map((option) => {
                const on = value.includes(option.value);
                return (
                  <CommandItem key={option.value} value={option.label} onSelect={() => toggle(option.value)}>
                    <span
                      aria-hidden
                      className={cn(
                        "flex size-4 shrink-0 items-center justify-center border",
                        multiple ? "rounded-sm" : "rounded-full",
                        on ? "border-primary bg-primary text-primary-foreground" : "border-input",
                      )}
                    >
                      {on && <Check className="size-3 text-current" />}
                    </span>
                    {option.icon}
                    <span className="min-w-0 flex-1 truncate">{option.label}</span>
                    {option.count !== undefined && <span className="text-faint tabular-nums">{option.count}</span>}
                  </CommandItem>
                );
              })}
            </CommandGroup>
            {chosen.length > 0 && (
              <>
                <CommandSeparator />
                <CommandGroup>
                  <CommandItem onSelect={() => onChange([])} className="justify-center text-muted-foreground">
                    Clear filter
                  </CommandItem>
                </CommandGroup>
              </>
            )}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}

/** A day as the URL keeps it: `2026-10-29`, in the viewer's own calendar. */
export function dayKey(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

export function parseDay(day: string | undefined): Date | undefined {
  if (!day || !/^\d{4}-\d{2}-\d{2}$/.test(day)) return undefined;
  const [y, m, d] = day.split("-").map(Number);
  return new Date(y!, m! - 1, d!);
}

const short = new Intl.DateTimeFormat("en", { month: "short", day: "numeric" });

export type DayRange = { from?: string; to?: string };

const PRESETS = [
  { days: 1, label: "Today" },
  { days: 7, label: "Last 7 days" },
  { days: 30, label: "Last 30 days" },
  { days: 90, label: "Last 90 days" },
] as const;

function presetRange(days: number): DayRange {
  const end = new Date();
  const start = new Date(end);
  start.setDate(end.getDate() - (days - 1));
  return { from: dayKey(start), to: dayKey(end) };
}

/** What a range reads as on its chip: a preset's name, or its two days. */
function rangeLabel(range: DayRange): string | undefined {
  if (!range.from && !range.to) return undefined;
  const preset = PRESETS.find((p) => {
    const r = presetRange(p.days);
    return r.from === range.from && r.to === range.to;
  });
  if (preset) return preset.label;
  const from = parseDay(range.from);
  const to = parseDay(range.to);
  if (from && to) return range.from === range.to ? short.format(from) : `${short.format(from)} – ${short.format(to)}`;
  if (from) return `Since ${short.format(from)}`;
  return to ? `Until ${short.format(to)}` : undefined;
}

/**
 * One control for a span of days: presets for the usual questions, and two
 * months to pick any other range. The days are inclusive and in the
 * viewer's time zone.
 */
export function DateRangeFilter({
  title = "Date",
  value,
  onChange,
}: {
  title?: string;
  value: DayRange;
  onChange: (value: DayRange) => void;
}) {
  const [open, setOpen] = useState(false);
  const label = rangeLabel(value);
  const selected = { from: parseDay(value.from), to: parseDay(value.to) };
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <Button
          variant="outline"
          aria-label={label ? `${title}: ${label}` : title}
          className={cn("shrink-0 gap-1.5 px-3", !label && "border-dashed text-muted-foreground")}
        >
          <CalendarIcon />
          {title}
          {label && (
            <>
              <Separator orientation="vertical" className="mx-0.5 data-[orientation=vertical]:h-4" />
              <span className="font-normal tabular-nums">{label}</span>
            </>
          )}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="flex w-auto p-0">
        <div className="flex w-36 shrink-0 flex-col gap-0.5 border-r p-2">
          {PRESETS.map((preset) => (
            <Button
              key={preset.days}
              variant="ghost"
              size="sm"
              className="justify-start font-normal"
              onClick={() => {
                onChange(presetRange(preset.days));
                setOpen(false);
              }}
            >
              {preset.label}
            </Button>
          ))}
          {label && (
            <Button
              variant="ghost"
              size="sm"
              className="mt-auto justify-start font-normal text-muted-foreground"
              onClick={() => {
                onChange({});
                setOpen(false);
              }}
            >
              <X /> Any time
            </Button>
          )}
        </div>
        <Calendar
          mode="range"
          numberOfMonths={2}
          defaultMonth={selected.from ?? new Date(Date.now() - 30 * 86_400_000)}
          disabled={{ after: new Date() }}
          selected={selected.from ? { from: selected.from, to: selected.to } : undefined}
          onSelect={(range) => onChange({ from: range?.from && dayKey(range.from), to: range?.to && dayKey(range.to) })}
        />
      </PopoverContent>
    </Popover>
  );
}
