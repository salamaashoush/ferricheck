import { useBlocker } from "@tanstack/react-router";
import { useRef } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { ConfirmDialog } from "#/components/app/dialog";
import { Narrow, Page, PageHeader } from "#/components/app/page";

/**
 * A long form with a page of its own: the header at the page's start edge,
 * then the form in the 720px column under it. The form itself, its
 * ActionBar and its LeaveGuard are the children, so the page owns layout
 * and the form owns state.
 */
export function FormPage({
  title,
  description,
  meta,
  children,
}: {
  title: ReactNode;
  description?: ReactNode;
  meta?: ReactNode[];
  children: ReactNode;
}) {
  return (
    <Page>
      <PageHeader title={title} description={description} meta={meta} />
      <Narrow>{children}</Narrow>
    </Page>
  );
}

/**
 * The form's own actions, kept in view at the bottom of the viewport: Cancel
 * before the primary, and a note at the start saying what is unsaved.
 */
export function ActionBar({
  children,
  note,
  dirty,
  wide = false,
}: {
  children: ReactNode;
  note?: ReactNode;
  dirty?: boolean;
  /** Spans every column of a form laid out in a grid. */
  wide?: boolean;
}) {
  const text = note ?? (dirty ? "Unsaved changes" : undefined);
  return (
    <div
      className={cn(
        "sticky bottom-0 z-(--z-sticky) mt-8 -mb-16 flex min-h-16 flex-wrap items-center justify-end gap-2 border-t bg-background/95 py-3 backdrop-blur",
        wide && "xl:col-span-full",
      )}
    >
      {text && (
        <span role="status" className="mr-auto flex items-center gap-2 text-muted-foreground">
          {dirty && <span aria-hidden className="size-1.5 rounded-full bg-warn" />}
          {text}
        </span>
      )}
      {children}
    </div>
  );
}

/** Asks before navigating away from, or closing, a page with unsaved changes. */
export function LeaveGuard({ shouldBlock, description }: { shouldBlock: () => boolean; description: string }) {
  const blocker = useBlocker({ shouldBlockFn: shouldBlock, enableBeforeUnload: shouldBlock, withResolver: true });
  const leaving = useRef(false);
  return (
    <ConfirmDialog
      open={blocker.status === "blocked"}
      onOpenChange={(open) => {
        if (!open && !leaving.current) blocker.reset?.();
        leaving.current = false;
      }}
      title="Leave without saving?"
      description={description}
      action="Leave"
      cancelLabel="Keep editing"
      onConfirm={() => {
        leaving.current = true;
        blocker.proceed?.();
      }}
    />
  );
}
