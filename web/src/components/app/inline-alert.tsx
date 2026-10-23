import { CircleAlert, CircleCheck, Info, TriangleAlert } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { errorMessage } from "#/api/client";
import type { Tone } from "#/components/app/status";

const RULE: Record<Tone, string> = {
  bad: "border-l-bad",
  warn: "border-l-warn",
  ok: "border-l-ok",
  info: "border-l-info",
  neutral: "border-l-neutral",
};

const ICON: Record<Tone, { icon: typeof Info; className: string }> = {
  bad: { icon: CircleAlert, className: "text-bad-foreground" },
  warn: { icon: TriangleAlert, className: "text-warn-foreground" },
  ok: { icon: CircleCheck, className: "text-ok-foreground" },
  info: { icon: Info, className: "text-info-foreground" },
  neutral: { icon: Info, className: "text-muted-foreground" },
};

/** One page-level condition: a title, an optional sentence and one action. */
export function InlineAlert({
  tone = "neutral",
  title,
  children,
  action,
  className,
}: {
  tone?: Tone;
  title: ReactNode;
  children?: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  const { icon: Icon, className: iconClass } = ICON[tone];
  return (
    <div
      role={tone === "bad" ? "alert" : "status"}
      className={cn(
        "flex flex-wrap items-center gap-x-3 gap-y-1 rounded-lg border border-l-[3px] bg-card px-4 py-3",
        RULE[tone],
        className,
      )}
    >
      <Icon aria-hidden className={cn("size-4 shrink-0", iconClass)} />
      <span className="font-medium">{title}</span>
      {children && <span className="min-w-0 text-muted-foreground">{children}</span>}
      {action && <span className="ml-auto flex items-center gap-2">{action}</span>}
    </div>
  );
}

/** A form save's failure, from a `useAction` made with `inline`, until the next attempt. */
export function ActionError({
  action,
  title,
  className,
}: {
  action: { error: unknown };
  title: ReactNode;
  className?: string;
}) {
  if (!action.error) return null;
  return (
    <InlineAlert tone="bad" title={title} className={className}>
      {errorMessage(action.error)}
    </InlineAlert>
  );
}
