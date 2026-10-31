import { createContext, useCallback, useContext, useEffect, useId, useMemo, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { cn } from "cn";
import { errorMessage } from "#/api/client";
import { LeaveGuard } from "#/components/app/form-page";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page } from "#/components/app/page";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";

type Registry = { set: (id: string, dirty: boolean) => void };

const DirtyCards = createContext<Registry | null>(null);

/**
 * The one guard for every SettingsCard inside it: leaving the page while
 * any card holds an unsaved change asks first, once, however many cards
 * are dirty.
 */
export function CardGuard({ children }: { children: ReactNode }) {
  const dirty = useRef(new Set<string>());
  const registry = useMemo<Registry>(
    () => ({
      set: (id, isDirty) => {
        if (isDirty) dirty.current.add(id);
        else dirty.current.delete(id);
      },
    }),
    [],
  );
  return (
    <DirtyCards.Provider value={registry}>
      {children}
      <LeaveGuard
        shouldBlock={() => dirty.current.size > 0}
        description="A setting on this page has changes that have not been saved."
      />
    </DirtyCards.Provider>
  );
}

/**
 * A settings page: the page's header at the start edge like every other
 * H1, then the settings menu in a 200px column, sticky under the top bar,
 * beside the 720px settings column. The page renders its header and cards
 * as it always has; the grid takes the header across both columns and
 * every card into the second. Below `lg` the menu is a row above the cards.
 */
export function SettingsLayout({ menu, children }: { menu: ReactNode; children: ReactNode }) {
  return (
    <CardGuard>
      <Page>
        <div className="grid grid-cols-1 lg:grid-cols-[200px_minmax(0,720px)] lg:gap-x-12">
          <div className="row-start-2 mb-6 min-w-0 lg:col-start-1 lg:mb-0 lg:[grid-row:2/span_100]">
            <div className="lg:sticky lg:top-20">{menu}</div>
          </div>
          <div className="contents [&>*:not(header)]:min-w-0 [&>header]:row-start-1 lg:[&>*:not(header)]:col-start-2 lg:[&>header]:col-span-2">
            {children}
          </div>
        </div>
      </Page>
    </CardGuard>
  );
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/**
 * An editable copy of saved values, and whether it differs from them. When
 * the saved values change underneath (a refetch, another tab) an untouched
 * draft follows them; an edited one is kept. `commit` takes the server's
 * answer after a save, so a value it normalised does not read as unsaved.
 */
export function useDraft<T>(saved: T) {
  const [draft, setDraft] = useState(saved);
  const [base, setBase] = useState(saved);
  if (!same(saved, base)) {
    setBase(saved);
    if (same(draft, base)) setDraft(saved);
  }
  const dirty = !same(draft, base);
  return {
    draft,
    setDraft,
    dirty,
    update: useCallback((patch: Partial<T>) => setDraft((current) => ({ ...current, ...patch })), []),
    reset: () => setDraft(base),
    commit: (next: T) => {
      setBase(next);
      setDraft(next);
    },
  };
}

export type SettingsSave = {
  dirty: boolean;
  pending: boolean;
  onSave: () => unknown;
  /** Defaults to "Save". */
  label?: string;
};

/**
 * One setting, or one small group of them: a bordered card with a title, a
 * description and its controls, over a footer strip with helper text on the
 * left and the card's own action on the right. With `save` the card is its
 * own form: Save stays disabled until something changed, Enter in a field
 * saves this card alone, and a failure shows inside the card.
 */
export function SettingsCard({
  title,
  description,
  hint,
  save,
  error,
  errorTitle = "Not saved",
  actions,
  tone,
  readOnly = false,
  id,
  headerActions,
  list,
  children,
}: {
  title: ReactNode;
  description?: ReactNode;
  /** Helper text at the start of the footer: a limit, a link to docs, why it is read-only. */
  hint?: ReactNode;
  save?: SettingsSave;
  /** A failed save, from a `useAction` made with `inline`. */
  error?: unknown;
  errorTitle?: string;
  /** Footer actions besides Save, or instead of it. */
  actions?: ReactNode;
  /** `danger` for an action that destroys data. */
  tone?: "danger";
  /** Shows the values but disables every control, for people who cannot change them. */
  readOnly?: boolean;
  id?: string;
  /** An action beside the title, such as "Add variable" for the list below. */
  headerActions?: ReactNode;
  /** A table or list filling the card's width under the header; give a DataTable `bare`. */
  list?: ReactNode;
  children?: ReactNode;
}) {
  const registry = useContext(DirtyCards);
  const key = useId();
  const titleId = `${key}-title`;
  const dirty = Boolean(save?.dirty) && !readOnly;
  useEffect(() => {
    registry?.set(key, dirty);
    return () => registry?.set(key, false);
  }, [registry, key, dirty]);

  const body = (
    <>
      <div className="flex flex-col gap-5 p-6">
        <div className="flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
          <div className="flex min-w-0 flex-1 basis-72 flex-col gap-1.5">
            <h2 id={titleId} className="type-card-title">
              {title}
            </h2>
            {description && <div className="max-w-[72ch] type-prose text-muted-foreground">{description}</div>}
          </div>
          {headerActions && <div className="flex shrink-0 flex-wrap items-center gap-2">{headerActions}</div>}
        </div>
        {error ? (
          <InlineAlert tone="bad" title={errorTitle}>
            {errorMessage(error)}
          </InlineAlert>
        ) : null}
        {children && (
          <fieldset disabled={readOnly || save?.pending} className="flex min-w-0 flex-col gap-5">
            {children}
          </fieldset>
        )}
      </div>
      {list && <div className="border-t">{list}</div>}
      {(hint || save || actions) && (
        <div
          className={cn(
            "flex min-h-14 flex-wrap items-center justify-end gap-x-4 gap-y-2 border-t bg-sunken px-6 py-3",
            tone === "danger" && "border-bad/30 bg-bad-subtle",
          )}
        >
          {hint && <div className="mr-auto min-w-0 text-muted-foreground">{hint}</div>}
          {(actions || (save && !readOnly)) && (
            <div className="flex flex-wrap items-center gap-2">
              {actions}
              {save && !readOnly && (
                <Button
                  type="submit"
                  size="sm"
                  disabled={!save.dirty || save.pending}
                  aria-busy={save.pending || undefined}
                >
                  {save.pending && <Spinner />}
                  {save.label ?? "Save"}
                </Button>
              )}
            </div>
          )}
        </div>
      )}
    </>
  );

  // Drawn for the 720px settings column, and kept to it on wider pages.
  const frame = cn(
    "mt-6 max-w-[720px] overflow-clip rounded-lg border bg-card first:mt-0",
    tone === "danger" && "border-bad/40",
  );

  if (!save) {
    return (
      <section id={id} aria-labelledby={titleId} className={frame}>
        {body}
      </section>
    );
  }
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (save.dirty && !save.pending && !readOnly) void save.onSave();
  };
  return (
    <form id={id} method="post" noValidate aria-labelledby={titleId} className={frame} onSubmit={submit}>
      {body}
    </form>
  );
}
