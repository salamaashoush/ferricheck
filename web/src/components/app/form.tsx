import { createFormHook, createFormHookContexts } from "@tanstack/react-form";
import type { AnyFieldApi, AnyFormApi } from "@tanstack/react-form";
import { useBlocker } from "@tanstack/react-router";
import { ChevronDown, Eye, EyeOff } from "lucide-react";
import { useState, type ComponentProps, type ReactNode } from "react";
import { cn } from "cn";
import { ApiError, errorMessage } from "#/api/client";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "#/components/ui/input-group";
import { Spinner } from "#/components/ui/spinner";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";

export const { fieldContext, formContext, useFieldContext, useFormContext } = createFormHookContexts();

type Errors = Array<{ message?: string } | string | undefined>;

/** Validation errors arrive as schema issues or plain strings. */
function issues(errors: Errors): Array<{ message?: string }> {
  return errors.map((error) => (typeof error === "string" ? { message: error } : (error ?? {})));
}

type TextFieldProps = {
  label: string;
  description?: ReactNode;
} & Omit<ComponentProps<typeof Input>, "value" | "onChange" | "onBlur" | "name">;

function TextField({ label, description, ...input }: TextFieldProps) {
  const field = useFieldContext<string>();
  const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
  return (
    <Field data-invalid={invalid || undefined}>
      <FieldLabel htmlFor={field.name}>{label}</FieldLabel>
      <Input
        id={field.name}
        name={field.name}
        value={field.state.value ?? ""}
        onBlur={field.handleBlur}
        onChange={(event) => field.handleChange(event.target.value)}
        aria-invalid={invalid}
        {...input}
      />
      {description && !invalid && <FieldDescription>{description}</FieldDescription>}
      {invalid && <FieldError errors={issues(field.state.meta.errors as Errors)} />}
    </Field>
  );
}

function PasswordField({ label, description, aside, ...input }: TextFieldProps & { aside?: ReactNode }) {
  const field = useFieldContext<string>();
  const [visible, setVisible] = useState(false);
  const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
  return (
    <Field data-invalid={invalid || undefined}>
      <div className="flex items-center justify-between gap-2">
        <FieldLabel htmlFor={field.name}>{label}</FieldLabel>
        {aside}
      </div>
      <InputGroup>
        <InputGroupInput
          id={field.name}
          name={field.name}
          type={visible ? "text" : "password"}
          value={field.state.value ?? ""}
          onBlur={field.handleBlur}
          onChange={(event) => field.handleChange(event.target.value)}
          aria-invalid={invalid}
          {...input}
        />
        <InputGroupAddon align="inline-end">
          <InputGroupButton
            size="icon-xs"
            aria-label={visible ? "Hide password" : "Show password"}
            aria-pressed={visible}
            onClick={() => setVisible((shown) => !shown)}
          >
            {visible ? <EyeOff /> : <Eye />}
          </InputGroupButton>
        </InputGroupAddon>
      </InputGroup>
      {description && !invalid && <FieldDescription>{description}</FieldDescription>}
      {invalid && <FieldError errors={issues(field.state.meta.errors as Errors)} />}
    </Field>
  );
}

function NumberField({ label, description, ...input }: TextFieldProps) {
  const field = useFieldContext<number | undefined>();
  const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
  return (
    <Field data-invalid={invalid || undefined}>
      <FieldLabel htmlFor={field.name}>{label}</FieldLabel>
      <Input
        id={field.name}
        name={field.name}
        type="number"
        inputMode="numeric"
        value={field.state.value ?? ""}
        onBlur={field.handleBlur}
        onChange={(event) => field.handleChange(event.target.value === "" ? undefined : Number(event.target.value))}
        aria-invalid={invalid}
        {...input}
      />
      {description && !invalid && <FieldDescription>{description}</FieldDescription>}
      {invalid && <FieldError errors={issues(field.state.meta.errors as Errors)} />}
    </Field>
  );
}

function TextareaField({
  label,
  description,
  ...input
}: { label: string; description?: ReactNode } & Omit<ComponentProps<typeof Textarea>, "value" | "onChange" | "name">) {
  const field = useFieldContext<string>();
  const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
  return (
    <Field data-invalid={invalid || undefined}>
      <FieldLabel htmlFor={field.name}>{label}</FieldLabel>
      <Textarea
        id={field.name}
        name={field.name}
        value={field.state.value ?? ""}
        onBlur={field.handleBlur}
        onChange={(event) => field.handleChange(event.target.value)}
        aria-invalid={invalid}
        {...input}
      />
      {description && !invalid && <FieldDescription>{description}</FieldDescription>}
      {invalid && <FieldError errors={issues(field.state.meta.errors as Errors)} />}
    </Field>
  );
}

function SwitchField({ label, description }: { label: string; description?: ReactNode }) {
  const field = useFieldContext<boolean>();
  return (
    <Field orientation="horizontal" className="justify-between">
      <div className="flex flex-col gap-1">
        <FieldLabel htmlFor={field.name}>{label}</FieldLabel>
        {description && <FieldDescription>{description}</FieldDescription>}
      </div>
      <Switch id={field.name} checked={field.state.value} onCheckedChange={field.handleChange} />
    </Field>
  );
}

function SubmitButton({ children, ...props }: ComponentProps<typeof Button>) {
  const form = useFormContext();
  return (
    <form.Subscribe selector={(state) => [state.canSubmit, state.isSubmitting] as const}>
      {([canSubmit, submitting]) => (
        <Button type="submit" disabled={!canSubmit || submitting} {...props}>
          {submitting && <Spinner />}
          {children}
        </Button>
      )}
    </form.Subscribe>
  );
}

/** A titled group of fields; forms are a stack of these in the narrow column. */
export function FormSection({
  title,
  description,
  children,
  actions,
  tone,
}: {
  title: ReactNode;
  description?: ReactNode;
  children: ReactNode;
  /** Buttons that act on this section alone, aligned under its fields. */
  actions?: ReactNode;
  /** `bad` marks a section whose actions destroy data. */
  tone?: "bad";
}) {
  return (
    <section className="mt-8 first:mt-0">
      <h2 className="type-heading">{title}</h2>
      {description && <p className="mt-0.5 text-muted-foreground">{description}</p>}
      <div className={cn("mt-3 rounded-lg border bg-card", tone === "bad" && "border-bad/40")}>
        <div className="flex flex-col gap-5 p-4">{children}</div>
        {actions && (
          <div className="flex flex-wrap items-center justify-end gap-2 border-t bg-sunken px-4 py-2.5">{actions}</div>
        )}
      </div>
    </section>
  );
}

/**
 * Options most forms leave alone, collapsed under a heading that names what
 * they change and a line saying what is set. The fields stay mounted while
 * collapsed, so a server error can still find its field, and a group whose
 * field has one opens itself.
 */
export function OptionGroup({
  title,
  summary,
  invalid = false,
  children,
}: {
  title: string;
  summary: string;
  invalid?: boolean;
  children: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const [wasInvalid, setWasInvalid] = useState(invalid);
  if (invalid !== wasInvalid) {
    setWasInvalid(invalid);
    if (invalid) setOpen(true);
  }
  return (
    <Collapsible open={open} onOpenChange={setOpen} className="rounded-md border">
      <CollapsibleTrigger className="group flex w-full items-center justify-between gap-3 rounded-md px-3 py-2.5 text-left focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
        <span className="flex min-w-0 flex-col">
          <span className="type-label">{title}</span>
          <span className="truncate text-muted-foreground">{summary}</span>
        </span>
        <ChevronDown
          aria-hidden
          className="size-4 shrink-0 text-muted-foreground transition-transform duration-(--duration-base) group-data-[state=open]:rotate-180 motion-reduce:transition-none"
        />
      </CollapsibleTrigger>
      <CollapsibleContent forceMount className="flex flex-col gap-5 border-t px-3 py-4 data-[state=closed]:hidden">
        {children}
      </CollapsibleContent>
    </Collapsible>
  );
}

/** The form's own actions, kept in view at the bottom of the viewport. */
export function ActionBar({ children, note }: { children: ReactNode; note?: ReactNode }) {
  return (
    <div className="sticky bottom-0 z-(--z-sticky) -mx-4 mt-8 flex flex-wrap items-center justify-end gap-2 border-t bg-background/95 px-4 py-3 backdrop-blur md:-mx-8 md:px-8">
      {note && <span className="mr-auto type-meta text-faint">{note}</span>}
      {children}
    </div>
  );
}

/** A form's `listeners.onChange`: a server error describes the value it saw, so editing the field retires it. */
export function retireServerError({ fieldApi }: { fieldApi: AnyFieldApi }) {
  if (fieldApi.state.meta.errorMap.onServer)
    fieldApi.setMeta((meta) => ({ ...meta, errorMap: { ...meta.errorMap, onServer: undefined } }));
}

/** Retires every server error, so the next submit is judged afresh. */
export function clearServerErrors(form: AnyFormApi) {
  for (const name of Object.keys(form.fieldInfo)) {
    if (form.getFieldMeta(name)?.errorMap.onServer)
      form.setFieldMeta(name, (meta) => ({ ...meta, errorMap: { ...meta.errorMap, onServer: undefined } }));
  }
}

/** Puts `message` on the named field; false when the form has no such field. */
export function showServerError(form: AnyFormApi, name: string, message: string): boolean {
  if (!form.getFieldInfo(name)?.instance) return false;
  form.setFieldMeta(name, (meta) => ({ ...meta, isTouched: true, errorMap: { ...meta.errorMap, onServer: message } }));
  return true;
}

/**
 * Puts a failed save's error on the field the API names, translated by
 * `fieldOf` where the form calls it something else. Returns the message when
 * no field takes it, for the form's own alert.
 */
export function placeError(
  form: AnyFormApi,
  cause: unknown,
  fieldOf: (field: string) => string | undefined = (field) => field,
): string | undefined {
  const field = cause instanceof ApiError && cause.field ? fieldOf(cause.field) : undefined;
  if (field && showServerError(form, field, errorMessage(cause))) return undefined;
  return errorMessage(cause);
}

/** Asks before navigating away from, or closing, a page with unsaved changes. */
export function LeaveGuard({ shouldBlock, description }: { shouldBlock: () => boolean; description: string }) {
  const blocker = useBlocker({ shouldBlockFn: shouldBlock, enableBeforeUnload: shouldBlock, withResolver: true });
  return (
    <AlertDialog open={blocker.status === "blocked"}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>Leave without saving?</AlertDialogTitle>
          <AlertDialogDescription>{description}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={() => blocker.reset?.()}>Keep editing</AlertDialogCancel>
          <AlertDialogAction variant="destructive" onClick={() => blocker.proceed?.()}>
            Leave
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

export const { useAppForm, withForm } = createFormHook({
  fieldContext,
  formContext,
  fieldComponents: { TextField, PasswordField, NumberField, TextareaField, SwitchField },
  formComponents: { SubmitButton },
});
