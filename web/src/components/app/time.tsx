import { createContext, useContext, useEffect, useState } from "react";
import { cn } from "cn";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { ago, duration, seconds, when } from "#/lib/format";

/** Re-renders every `ms`, so relative times stay true on a page left open. */
function useNow(ms = 30_000) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), ms);
    return () => clearInterval(timer);
  }, [ms]);
  return now;
}

/**
 * The time zone absolute times below it are shown in, naming it: a status
 * page's, so every reader sees the same clock. Unset, the reader's own.
 */
export const TimeZone = createContext<string | undefined>(undefined);

/**
 * A relative time ("3 minutes ago") with the absolute time on hover. The
 * server and the browser render it a moment apart, so only this text node
 * is allowed to differ at hydration.
 */
export function Timestamp({ iso, className, absolute }: { iso: string; className?: string; absolute?: boolean }) {
  const now = useNow();
  const zone = useContext(TimeZone);
  if (absolute) {
    return (
      <time dateTime={iso} className={cn("tabular-nums", className)} suppressHydrationWarning>
        {when(iso, zone)}
      </time>
    );
  }
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        {/* Focusable, so a keyboard reaches the exact time the tooltip holds. */}
        <time
          dateTime={iso}
          tabIndex={0}
          className={cn(
            "rounded-sm focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
            className,
          )}
          suppressHydrationWarning
        >
          {ago(iso, now)}
        </time>
      </TooltipTrigger>
      <TooltipContent>{when(iso, zone)}</TooltipContent>
    </Tooltip>
  );
}

/** How long until `until`, counting down each second; zero once it passed. */
export function Remaining({ until, className }: { until: number; className?: string }) {
  const now = useNow(1_000);
  return (
    <span className={cn("tabular-nums", className)} suppressHydrationWarning>
      {seconds(until - now)}
    </span>
  );
}

/** How long something lasted, or has lasted so far when `to` is empty. */
export function Elapsed({ from, to, className }: { from: string; to?: string | null; className?: string }) {
  const now = useNow(to ? 3_600_000 : 1_000);
  return (
    <span className={cn("tabular-nums", className)} suppressHydrationWarning>
      {duration(from, to, now)}
    </span>
  );
}
