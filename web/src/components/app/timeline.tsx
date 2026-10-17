import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { TEXT } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { ago, when } from "#/lib/format";

export type TimelineEvent = {
  id: string;
  icon: LucideIcon;
  tone?: Tone;
  /** Who did it and what, e.g. "Salama acknowledged". */
  title: ReactNode;
  at: string;
  body?: ReactNode;
};

/** Events in order on a vertical rail, with absolute times and the relative one on hover. */
export function Timeline({ events, className }: { events: TimelineEvent[]; className?: string }) {
  return (
    <ol className={cn("flex flex-col", className)}>
      {events.map((event, i) => (
        <li key={event.id} className="relative flex gap-3 pb-5 last:pb-0">
          {i < events.length - 1 && <span aria-hidden className="absolute top-6 bottom-0 left-[9px] w-px bg-border" />}
          <span
            className={cn(
              "relative mt-0.5 grid size-[19px] shrink-0 place-items-center rounded-full border bg-card [&_svg]:size-3",
              event.tone ? TEXT[event.tone] : "text-muted-foreground",
            )}
          >
            <event.icon aria-hidden />
          </span>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-baseline gap-x-2">
              <span>{event.title}</span>
              <Tooltip>
                <TooltipTrigger asChild>
                  <time dateTime={event.at} className="type-meta text-faint tabular-nums">
                    {when(event.at)}
                  </time>
                </TooltipTrigger>
                <TooltipContent>{ago(event.at)}</TooltipContent>
              </Tooltip>
            </div>
            {event.body && <div className="mt-1 type-prose break-words">{event.body}</div>}
          </div>
        </li>
      ))}
    </ol>
  );
}
