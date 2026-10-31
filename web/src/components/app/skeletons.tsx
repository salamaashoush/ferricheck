import { Page } from "#/components/app/page";
import { Skeleton } from "#/components/ui/skeleton";

function Header({ actions = true }: { actions?: boolean }) {
  return (
    <div className="mb-6 flex items-start justify-between gap-6">
      <div className="flex flex-col gap-2">
        <Skeleton className="h-6 w-48" />
        <Skeleton className="h-4 w-72 max-w-full" />
      </div>
      {actions && <Skeleton className="h-9 w-28" />}
    </div>
  );
}

export function TableSkeleton({ rows = 6 }: { rows?: number }) {
  return (
    <div className="overflow-hidden rounded-lg border bg-card">
      <div className="h-10 border-b bg-sunken" />
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="flex h-11 items-center gap-6 border-b px-4 last:border-0">
          <Skeleton className="h-3.5 w-40" />
          <Skeleton className="hidden h-3.5 w-24 sm:block" />
          <Skeleton className="ml-auto h-3.5 w-14" />
        </div>
      ))}
    </div>
  );
}

function Strip() {
  return (
    <div className="grid grid-cols-2 gap-px overflow-hidden rounded-lg border bg-border lg:grid-cols-4">
      {Array.from({ length: 4 }, (_, i) => (
        <div key={i} className="flex flex-col gap-2 bg-card px-4 py-3.5">
          <Skeleton className="h-3 w-20" />
          <Skeleton className="h-6 w-24" />
          <Skeleton className="h-3 w-28" />
        </div>
      ))}
    </div>
  );
}

/** Shown while a route's loader runs, shaped like the template it becomes. */
export function PageSkeleton({
  template,
}: {
  template: "dashboard" | "list" | "detail" | "form" | "settings" | "review";
}) {
  const body = {
    dashboard: (
      <>
        <Strip />
        <Skeleton className="mt-8 mb-3 h-5 w-24" />
        <TableSkeleton rows={3} />
        <Skeleton className="mt-8 mb-3 h-5 w-24" />
        <TableSkeleton rows={5} />
      </>
    ),
    list: (
      <>
        <div className="mb-3 flex gap-2">
          <Skeleton className="h-9 w-64" />
          <Skeleton className="h-9 w-72" />
        </div>
        <TableSkeleton rows={8} />
      </>
    ),
    detail: (
      <>
        <Skeleton className="mb-6 h-9 w-full" />
        <Strip />
        <Skeleton className="mt-8 h-56 w-full rounded-lg" />
        <Skeleton className="mt-8 mb-3 h-5 w-24" />
        <TableSkeleton rows={5} />
      </>
    ),
    review: (
      <>
        <Skeleton className="mb-6 h-12 w-full" />
        <Strip />
        <Skeleton className="mt-8 mb-3 h-9 w-96 max-w-full" />
        <div className="grid grid-cols-1 items-start gap-4 lg:grid-cols-[300px_minmax(0,1fr)]">
          <div className="flex flex-col gap-px overflow-hidden rounded-lg border bg-border">
            {Array.from({ length: 6 }, (_, i) => (
              <div key={i} className="flex h-[52px] items-center gap-3 bg-card px-3">
                <Skeleton className="size-4" />
                <div className="flex flex-1 flex-col gap-1.5">
                  <Skeleton className="h-3.5 w-28" />
                  <Skeleton className="h-3 w-40" />
                </div>
              </div>
            ))}
          </div>
          <Skeleton className="h-[360px] w-full rounded-lg lg:h-[560px]" />
        </div>
      </>
    ),
    form: (
      <div className="flex flex-col gap-8">
        {Array.from({ length: 3 }, (_, i) => (
          <div key={i} className="flex flex-col gap-3">
            <Skeleton className="h-5 w-32" />
            <Skeleton className="h-9 w-full" />
            <Skeleton className="h-9 w-2/3" />
          </div>
        ))}
      </div>
    ),
    settings: (
      <div className="flex flex-col gap-6">
        {Array.from({ length: 2 }, (_, i) => (
          <div key={i} className="overflow-hidden rounded-lg border bg-card">
            <div className="flex flex-col gap-3 p-6">
              <Skeleton className="h-6 w-40" />
              <Skeleton className="h-4 w-80 max-w-full" />
              <Skeleton className="mt-2 h-9 w-full max-w-sm" />
            </div>
            <div className="h-14 border-t bg-sunken" />
          </div>
        ))}
      </div>
    ),
  }[template];
  if (template === "settings")
    return (
      <div aria-busy="true" aria-label="Loading">
        <Header actions={false} />
        {body}
      </div>
    );
  return (
    <Page size={template === "list" || template === "detail" ? "wide" : "default"}>
      <div aria-busy="true" aria-label="Loading">
        <Header actions={template !== "detail"} />
        {body}
      </div>
    </Page>
  );
}
