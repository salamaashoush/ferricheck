import type { AnyFormApi } from "@tanstack/react-form";
import { createContext, useCallback, useContext, useEffect, useId, useMemo, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { cn } from "cn";
import { ApiError, errorMessage } from "#/api/client";
import { clearServerErrors, placeError } from "#/components/app/form";
import { InlineAlert } from "#/components/app/inline-alert";
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "#/components/ui/alert-dialog";
import { Button } from "#/components/ui/button";
import { FieldDescription, FieldError } from "#/components/ui/field";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogTitle,
  DialogTrigger,
} from "#/components/ui/dialog";
import { Input } from "#/components/ui/input";
import { Label } from "#/components/ui/label";
import { Spinner } from "#/components/ui/spinner";

export type ModalSize = "sm" | "md" | "lg" | "xl";

const WIDTH: Record<ModalSize, string> = {
  sm: "sm:max-w-[420px]",
  md: "sm:max-w-[540px]",
  lg: "sm:max-w-[720px]",
  xl: "sm:max-w-[860px]",
};

// Every modal shares one frame: a header, a body that scrolls on its own,
// and a footer strip whose actions stay in view however long the body is.
const FRAME =
  "flex max-h-[calc(100dvh-2rem)] flex-col gap-0 overflow-hidden rounded-xl bg-background p-0 sm:max-h-[calc(100dvh-4rem)]";
const HEADER = "flex flex-col gap-1.5 px-6 pt-6 pb-1";
const TITLE = "type-card-title";
const DESCRIPTION = "type-prose text-muted-foreground";
const BODY = "flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-6 pt-4 pb-6";
const FOOTER = "flex shrink-0 flex-wrap items-center gap-2 border-t bg-sunken px-6 py-3";

/**
 * Returns focus to whatever opened the dialog. Radix returns it only to a
 * DialogTrigger, and most dialogs here are opened from a button, a menu item
 * or the URL instead, which would leave focus on the page's body.
 */
function useReturnFocus() {
  const opener = useRef<HTMLElement | null>(null);
  return {
    onOpenAutoFocus: () => {
      opener.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    },
    onCloseAutoFocus: (event: Event) => {
      const target = opener.current;
      if (!target?.isConnected) return;
      event.preventDefault();
      target.focus();
    },
  };
}

function focusFirstInvalid(root: HTMLElement | null, fallback: HTMLElement | null) {
  requestAnimationFrame(() => {
    const field = root?.querySelector<HTMLElement>('[aria-invalid="true"]');
    (field ?? fallback)?.focus();
  });
}

/**
 * The one modal: a header with a title and description, a body, and a footer
 * strip. Content that is not a form uses it directly; forms use FormDialog
 * and destructive confirmations ConfirmDialog, which share its frame.
 */
export function Modal({
  open,
  onOpenChange,
  trigger,
  title,
  description,
  size = "md",
  footer,
  children,
}: {
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  trigger?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  size?: ModalSize;
  /** Footer actions; defaults to a single Close. */
  footer?: ReactNode;
  children: ReactNode;
}) {
  const focus = useReturnFocus();
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      {trigger && <DialogTrigger asChild>{trigger}</DialogTrigger>}
      <DialogContent className={cn(FRAME, WIDTH[size])} {...focus}>
        <div className={HEADER}>
          <DialogTitle className={TITLE}>{title}</DialogTitle>
          {description && <DialogDescription className={DESCRIPTION}>{description}</DialogDescription>}
        </div>
        <div className={BODY}>{children}</div>
        <div className={cn(FOOTER, "justify-end")}>
          {footer ?? (
            <DialogClose asChild>
              <Button variant="outline">Close</Button>
            </DialogClose>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

type FieldErrors = { register: (name: string) => () => void; errors: Record<string, string> };

const DialogFields = createContext<FieldErrors | null>(null);

/**
 * A field of a dialog whose state is plain React state rather than a
 * TanStack form: a server error naming `name` lands under it, its control
 * gets `aria-invalid` through `children`, and typing anywhere in the dialog
 * retires the error.
 */
export function DialogField({
  name,
  description,
  children,
}: {
  /** The API's name for the field, as `error.field` reports it. */
  name: string;
  /** Help under the control, which a server error replaces while it stands. */
  description?: ReactNode;
  children: (error: string | undefined) => ReactNode;
}) {
  const fields = useContext(DialogFields);
  const register = fields?.register;
  useEffect(() => register?.(name), [register, name]);
  const error = fields?.errors[name];
  return (
    <>
      {children(error)}
      {error ? <FieldError>{error}</FieldError> : description && <FieldDescription>{description}</FieldDescription>}
    </>
  );
}

/** What a submit handler returns to keep the dialog open, to show a result. */
export const KEEP_OPEN = Symbol("keep open");

/**
 * A modal holding a short form. Submitting runs `onSubmit`, or the TanStack
 * form's own submit when `form` is given; while it runs the actions are
 * disabled and the dialog cannot be dismissed. A failure stays in the
 * dialog: an error naming a field lands on that field, anything else in an
 * alert at the top of the body, and focus moves to whichever it was. Success
 * closes the dialog, unless the handler returns KEEP_OPEN to show `result`.
 */
export function FormDialog({
  open,
  onOpenChange,
  trigger,
  title,
  description,
  size = "md",
  submitLabel,
  destructive = false,
  form,
  onSubmit,
  fieldOf,
  errorTitle,
  result,
  footerStart,
  submitDisabled = false,
  children,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  trigger?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  size?: ModalSize;
  /** A verb and an object: "Create key", "Send invitation". */
  submitLabel: string;
  destructive?: boolean;
  form?: AnyFormApi;
  onSubmit?: () => Promise<unknown> | unknown;
  /** Translates an API field name to the form's, for `placeError`. */
  fieldOf?: (field: string) => string | undefined;
  /** The alert's title when a save fails for no one field, such as "Key not created". */
  errorTitle?: string;
  /** Shown in place of the form after a submit returned KEEP_OPEN, with a Done button. */
  result?: ReactNode;
  /** A link or secondary action at the start of the footer. */
  footerStart?: ReactNode;
  submitDisabled?: boolean;
  children: ReactNode;
}) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});
  const names = useRef(new Set<string>());
  const registerField = useCallback((name: string) => {
    names.current.add(name);
    return () => {
      names.current.delete(name);
    };
  }, []);
  const dialogFieldsValue = useMemo(
    () => ({ register: registerField, errors: fieldErrors }),
    [registerField, fieldErrors],
  );
  const bodyRef = useRef<HTMLDivElement>(null);
  const alertRef = useRef<HTMLDivElement>(null);
  const formId = useId();
  const focus = useReturnFocus();

  useEffect(() => {
    if (open) return;
    setError(undefined);
    setFieldErrors({});
    form?.reset();
  }, [open, form]);

  const close = (next: boolean) => {
    if (pending && !next) return;
    onOpenChange(next);
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    event.stopPropagation();
    if (pending) return;
    setError(undefined);
    setFieldErrors({});
    setPending(true);
    try {
      let outcome: unknown;
      if (form) {
        clearServerErrors(form);
        await form.handleSubmit();
        if (!form.state.isSubmitSuccessful) {
          focusFirstInvalid(bodyRef.current, null);
          return;
        }
        outcome = onSubmit ? await onSubmit() : undefined;
      } else {
        outcome = await onSubmit?.();
      }
      if (outcome !== KEEP_OPEN) onOpenChange(false);
    } catch (cause) {
      const field = cause instanceof ApiError && cause.field ? (fieldOf ?? ((f: string) => f))(cause.field) : undefined;
      if (!form && field && names.current.has(field)) {
        setFieldErrors({ [field]: errorMessage(cause) });
        // After the field has rendered as invalid.
        requestAnimationFrame(() => focusFirstInvalid(bodyRef.current, alertRef.current));
        return;
      }
      const message = form ? placeError(form, cause, fieldOf) : errorMessage(cause);
      setError(message);
      focusFirstInvalid(bodyRef.current, alertRef.current);
    } finally {
      setPending(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={close}>
      {trigger && <DialogTrigger asChild>{trigger}</DialogTrigger>}
      <DialogContent
        className={cn(FRAME, WIDTH[size])}
        onEscapeKeyDown={(event) => pending && event.preventDefault()}
        onInteractOutside={(event) => pending && event.preventDefault()}
        {...focus}
      >
        <div className={HEADER}>
          <DialogTitle className={TITLE}>{title}</DialogTitle>
          {description && <DialogDescription className={DESCRIPTION}>{description}</DialogDescription>}
        </div>
        {result ? (
          <>
            <div className={BODY}>{result}</div>
            <div className={cn(FOOTER, "justify-end")}>
              <DialogClose asChild>
                <Button>Done</Button>
              </DialogClose>
            </div>
          </>
        ) : (
          <form
            id={formId}
            method="post"
            noValidate
            onSubmit={(event) => void submit(event)}
            onChange={() => Object.keys(fieldErrors).length > 0 && setFieldErrors({})}
            className="flex min-h-0 flex-1 flex-col"
          >
            <div ref={bodyRef} className={BODY}>
              {error && (
                <div ref={alertRef} tabIndex={-1} className="outline-none">
                  <InlineAlert tone="bad" title={errorTitle ?? "Not saved"}>
                    {error}
                  </InlineAlert>
                </div>
              )}
              <fieldset disabled={pending} className="contents">
                <DialogFields.Provider value={dialogFieldsValue}>{children}</DialogFields.Provider>
              </fieldset>
            </div>
            <div className={cn(FOOTER, "justify-between")}>
              <DialogClose asChild>
                <Button type="button" variant="outline" disabled={pending}>
                  Cancel
                </Button>
              </DialogClose>
              <div className="flex flex-wrap items-center gap-2">
                {footerStart}
                <Button
                  type="submit"
                  variant={destructive ? "destructive" : "default"}
                  disabled={pending || submitDisabled}
                  aria-busy={pending || undefined}
                >
                  {pending && <Spinner />}
                  {submitLabel}
                </Button>
              </div>
            </div>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}

/**
 * Confirms an action that loses something, or changes many things at once.
 * The title asks the question, the description says what is lost, and the
 * action repeats the verb. An async `onConfirm` keeps the dialog open while
 * it runs and shows its failure inside. `confirmText` makes the person type
 * it first, for what cannot be undone. Wraps a trigger, or is controlled
 * with `open` when opened from a menu.
 */
export function ConfirmDialog({
  title,
  description,
  action = "Delete",
  confirmText,
  destructive = true,
  onConfirm,
  open: controlledOpen,
  onOpenChange,
  children,
  body,
  cancelLabel = "Cancel",
}: {
  title: string;
  description: ReactNode;
  /** An option the confirmation offers, such as also removing what depends on it. */
  body?: ReactNode;
  action?: string;
  confirmText?: string;
  /** False for a wide change that loses nothing, such as approving many. */
  destructive?: boolean;
  onConfirm: () => unknown;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  children?: ReactNode;
  cancelLabel?: string;
}) {
  const [ownOpen, setOwnOpen] = useState(false);
  const open = controlledOpen ?? ownOpen;
  const [typed, setTyped] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string>();
  const inputId = useId();
  const input = useRef<HTMLInputElement>(null);
  const focus = useReturnFocus();

  const setOpen = (next: boolean) => {
    if (pending && !next) return;
    if (controlledOpen === undefined) setOwnOpen(next);
    onOpenChange?.(next);
    if (!next) {
      setTyped("");
      setError(undefined);
    }
  };

  const confirm = async () => {
    setError(undefined);
    setPending(true);
    try {
      await onConfirm();
      setPending(false);
      setOpen(false);
    } catch (cause) {
      setPending(false);
      setError(errorMessage(cause));
    }
  };

  return (
    <AlertDialog open={open} onOpenChange={setOpen}>
      {children && <AlertDialogTrigger asChild>{children}</AlertDialogTrigger>}
      <AlertDialogContent
        className={cn(FRAME, WIDTH.sm)}
        onEscapeKeyDown={(event) => pending && event.preventDefault()}
        onOpenAutoFocus={(event) => {
          focus.onOpenAutoFocus();
          // Cancel takes focus by default; a confirmation that asks for typing starts in its field.
          if (confirmText === undefined) return;
          event.preventDefault();
          input.current?.focus();
        }}
        onCloseAutoFocus={focus.onCloseAutoFocus}
      >
        <div className={HEADER}>
          <AlertDialogTitle className={TITLE}>{title}</AlertDialogTitle>
          <AlertDialogDescription className={DESCRIPTION}>{description}</AlertDialogDescription>
        </div>
        <form
          method="post"
          className="flex min-h-0 flex-1 flex-col"
          onSubmit={(event) => {
            event.preventDefault();
            if (confirmText === undefined || typed === confirmText) void confirm();
          }}
        >
          {(confirmText !== undefined || error || body) && (
            <div className={cn(BODY, "gap-4")}>
              {body}
              {error && (
                <InlineAlert tone="bad" title={`Could not ${action.toLowerCase()}`}>
                  {error}
                </InlineAlert>
              )}
              {confirmText !== undefined && (
                <div className="flex flex-col gap-2">
                  <Label htmlFor={inputId} className="font-normal text-muted-foreground">
                    To confirm, type <span className="font-mono font-medium text-foreground">{confirmText}</span>
                  </Label>
                  <Input
                    ref={input}
                    id={inputId}
                    value={typed}
                    onChange={(event) => setTyped(event.target.value)}
                    autoComplete="off"
                    spellCheck={false}
                    translate="no"
                  />
                </div>
              )}
            </div>
          )}
          <div className={cn(FOOTER, "mt-5 justify-between", (confirmText !== undefined || error || body) && "mt-0")}>
            <AlertDialogCancel disabled={pending}>{cancelLabel}</AlertDialogCancel>
            <Button
              type="submit"
              variant={destructive ? "destructive" : "default"}
              disabled={pending || (confirmText !== undefined && typed !== confirmText)}
              aria-busy={pending || undefined}
            >
              {pending && <Spinner />}
              {action}
            </Button>
          </div>
        </form>
      </AlertDialogContent>
    </AlertDialog>
  );
}
