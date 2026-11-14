import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "#/components/ui/empty";

/**
 * What a region shows when it has nothing: an icon, one title, one sentence
 * and at most one primary action. `inline` is a single quiet line for
 * secondary lists inside a section.
 */
export function EmptyState({
  icon: Icon,
  title,
  description,
  action,
  variant = "block",
  wide = false,
  className,
}: {
  icon?: LucideIcon;
  title: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
  variant?: "block" | "inline";
  /** The action is a set of options side by side rather than a button. */
  wide?: boolean;
  className?: string;
}) {
  if (variant === "inline") {
    return (
      <div className={cn("flex flex-wrap items-center gap-x-3 gap-y-1 px-6 py-3 text-muted-foreground", className)}>
        <span>
          <span className="font-medium text-foreground">{title}</span>
          {description && <> {description}</>}
        </span>
        {action}
      </div>
    );
  }
  return (
    <Empty className={cn("gap-4 p-8 md:p-10", className)}>
      <EmptyHeader className="gap-1.5">
        {Icon && (
          <EmptyMedia
            variant="icon"
            className="mb-2 size-10 border bg-card text-muted-foreground [&_svg:not([class*='size-'])]:size-5"
          >
            <Icon />
          </EmptyMedia>
        )}
        <EmptyTitle>
          <span className="type-heading">{title}</span>
        </EmptyTitle>
        {description && <EmptyDescription>{description}</EmptyDescription>}
      </EmptyHeader>
      {action && <EmptyContent className={wide ? "max-w-2xl" : undefined}>{action}</EmptyContent>}
    </Empty>
  );
}
