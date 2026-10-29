import { ChevronDown, ChevronUp } from "lucide-react";
import { useEffect, useRef } from "react";
import type { ReactNode } from "react";
import { Button } from "#/components/ui/button";
import { Kbd } from "#/components/ui/kbd";
import { Sheet, SheetContent, SheetDescription, SheetTitle } from "#/components/ui/sheet";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

/**
 * One record of a list, read in full without leaving the list: a 520px
 * panel from the end edge with the record's title, its fields and, when it
 * was opened from a table, the previous and next rows (`k` and `j`).
 */
export function DetailSheet({
  open,
  onOpenChange,
  title,
  description,
  children,
  footer,
  onPrevious,
  onNext,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  description?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  onPrevious?: () => void;
  onNext?: () => void;
}) {
  const body = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (event.metaKey || event.ctrlKey || event.altKey || target?.closest("input, textarea, select")) return;
      if (event.key === "j" && onNext) onNext();
      if (event.key === "k" && onPrevious) onPrevious();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [open, onNext, onPrevious]);
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent
        side="right"
        className="w-full gap-0 sm:max-w-[520px]"
        onOpenAutoFocus={(event) => {
          // Into the record rather than onto Previous, whose tooltip would open with it.
          event.preventDefault();
          body.current?.focus();
        }}
      >
        <div className="flex items-start gap-3 border-b px-6 pt-5 pb-4 pr-12">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <SheetTitle className="type-heading break-words">{title}</SheetTitle>
            {description ? (
              <SheetDescription className="type-meta text-muted-foreground">{description}</SheetDescription>
            ) : (
              <SheetDescription className="sr-only">Details</SheetDescription>
            )}
          </div>
          {(onPrevious || onNext) && (
            <div className="flex shrink-0 items-center gap-1">
              <Step label="Previous" keyName="K" onClick={onPrevious}>
                <ChevronUp />
              </Step>
              <Step label="Next" keyName="J" onClick={onNext}>
                <ChevronDown />
              </Step>
            </div>
          )}
        </div>
        <div ref={body} tabIndex={-1} className="min-h-0 flex-1 overflow-y-auto px-6 py-5 outline-none">
          {children}
        </div>
        {footer && (
          <div className="flex min-h-14 items-center justify-end gap-2 border-t bg-sunken px-6 py-3">{footer}</div>
        )}
      </SheetContent>
    </Sheet>
  );
}

function Step({
  label,
  keyName,
  onClick,
  children,
}: {
  label: string;
  keyName: string;
  onClick?: () => void;
  children: ReactNode;
}) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button variant="outline" size="icon-sm" aria-label={label} disabled={!onClick} onClick={onClick}>
          {children}
        </Button>
      </TooltipTrigger>
      <TooltipContent>
        {label} <Kbd>{keyName}</Kbd>
      </TooltipContent>
    </Tooltip>
  );
}

/** The fields of a record in a sheet: label over value, one per row, a line between. */
export function SheetFields({ children }: { children: ReactNode }) {
  return <dl className="flex flex-col divide-y">{children}</dl>;
}

export function SheetField({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[8rem_minmax(0,1fr)] gap-4 py-2.5 first:pt-0">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </div>
  );
}
