import { createFormHook, createFormHookContexts } from "@tanstack/react-form";
import type { AnyFieldApi, AnyFormApi } from "@tanstack/react-form";
import { Calendar as CalendarIcon, ChevronDown, Eye, EyeOff } from "lucide-react";
import { Suspense, lazy, useEffect, useId, useRef, useState, type ComponentProps, type ReactNode } from "react";
import { cn } from "cn";
import { ApiError, errorMessage } from "#/api/client";
import { calendarDay } from "#/lib/format";
import { Button } from "#/components/ui/button";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Field, FieldDescription, FieldError, FieldLabel, FieldTitle } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  InputGroupText,
} from "#/components/ui/input-group";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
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

/** A duration's unit, shown inside the field and spoken with its label. */
const UNITS = { ms: "milliseconds", s: "seconds", min: "minutes" } as const;

function NumberField({ label, description, unit, ...input }: TextFieldProps & { unit?: keyof typeof UNITS }) {
  const field = useFieldContext<number | undefined>();
  const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
  const control = {
    id: field.name,
    name: field.name,
    type: "number",
    inputMode: "numeric",
    value: field.state.value ?? "",
    onBlur: field.handleBlur,
    onChange: (event: React.ChangeEvent<HTMLInputElement>) =>
      field.handleChange(event.target.value === "" ? undefined : Number(event.target.value)),
    "aria-invalid": invalid,
    ...input,
  } as const;
  return (
    <Field data-invalid={invalid || undefined}>
      <FieldLabel htmlFor={field.name}>
        {label}
        {unit && <span className="sr-only"> in {UNITS[unit]}</span>}
      </FieldLabel>
      {unit ? (
        <InputGroup>
          <InputGroupInput {...control} className="tabular-nums" />
          <InputGroupAddon align="inline-end" aria-hidden>
            <InputGroupText>{unit}</InputGroupText>
          </InputGroupAddon>
        </InputGroup>
      ) : (
        <Input {...control} />
      )}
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

// The calendar brings react-day-picker and date-fns, which sign-in and every
// form without a date would otherwise load; a date field fetches it when it
// mounts, before anyone can open it.
const loadCalendar = () => import("#/components/ui/calendar");
const Calendar = lazy(() => loadCalendar().then((module) => ({ default: module.Calendar })));

/**
 * A wall-clock date and time held as `YYYY-MM-DDTHH:MM`, the shape a
 * `datetime-local` input uses: a calendar in a popover for the day and a
 * time field beside it. The value names no zone; the form says which one
 * in `description`.
 */
function DateTimeField({ label, description }: { label: string; description?: ReactNode }) {
  const field = useFieldContext<string>();
  const labelId = useId();
  const [open, setOpen] = useState(false);
  const invalid = field.state.meta.isTouched && field.state.meta.errors.length > 0;
  const [date = "", time = ""] = (field.state.value ?? "").split("T");
  // Noon UTC, so the day shown is the day held whatever the browser's own zone.
  const day = date ? new Date(`${date}T12:00:00Z`) : undefined;
  const local = day && new Date(day.getUTCFullYear(), day.getUTCMonth(), day.getUTCDate());
  const set = (nextDate: string, nextTime: string) => field.handleChange(`${nextDate}T${nextTime || "00:00"}`);
  useEffect(() => void loadCalendar(), []);
  return (
    <Field data-invalid={invalid || undefined}>
      <FieldTitle id={labelId}>{label}</FieldTitle>
      <div role="group" aria-labelledby={labelId} className="flex gap-2">
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger asChild>
            <Button
              type="button"
              variant="outline"
              aria-label={`${label}, date`}
              aria-invalid={invalid}
              className="min-w-0 flex-1 justify-start font-normal"
            >
              <CalendarIcon className="text-muted-foreground" />
              <span className="truncate">{date ? calendarDay(date, { year: true }) : "Pick a date"}</span>
            </Button>
          </PopoverTrigger>
          <PopoverContent className="w-auto p-0" align="start">
            <Suspense>
              <Calendar
                mode="single"
                selected={local}
                defaultMonth={local}
                onSelect={(picked) => {
                  if (!picked) return;
                  const pad = (n: number) => String(n).padStart(2, "0");
                  set(`${picked.getFullYear()}-${pad(picked.getMonth() + 1)}-${pad(picked.getDate())}`, time);
                  field.handleBlur();
                  setOpen(false);
                }}
                autoFocus
              />
            </Suspense>
          </PopoverContent>
        </Popover>
        <Input
          type="time"
          aria-label={`${label}, time`}
          value={time}
          onChange={(event) => set(date, event.target.value)}
          onBlur={field.handleBlur}
          aria-invalid={invalid}
          className="w-28 shrink-0 appearance-none tabular-nums [&::-webkit-calendar-picker-indicator]:hidden"
        />
      </div>
      {description && !invalid && <FieldDescription>{description}</FieldDescription>}
      {invalid && <FieldError errors={issues(field.state.meta.errors as Errors)} />}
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

export type CollapsibleSummary = ReactNode | readonly (string | false | null | undefined)[];

/** Counts fields matching any exact name or nested prefix (`name.` or `name[`) that currently have errors. */
export function sectionErrorCount(
  fieldMeta: Record<string, { errors?: unknown[] } | undefined>,
  fields: readonly string[],
): number {
  let count = 0;
  for (const [name, meta] of Object.entries(fieldMeta)) {
    if (!meta?.errors?.length) continue;
    if (fields.some((f) => name === f || name.startsWith(`${f}.`) || name.startsWith(`${f}[`))) {
      count += 1;
    }
  }
  return count;
}

/** Renders a collapsible section's collapsed summary as quiet chips or a single truncated muted line. */
export function renderSummary(summary: CollapsibleSummary | undefined): ReactNode {
  if (Array.isArray(summary)) {
    const items = summary.filter((item): item is string => typeof item === "string" && item.length > 0);
    if (items.length === 0) return null;
    return (
      <span className="flex flex-wrap items-center gap-1.5">
        {items.map((item, i) => (
          <span
            key={i}
            className="inline-flex items-center rounded-sm border bg-sunken px-1.5 py-0.5 type-label font-normal text-muted-foreground"
          >
            {item}
          </span>
        ))}
      </span>
    );
  }
  if (!summary) return null;
  return <span className="block truncate type-meta text-muted-foreground">{summary}</span>;
}

/**
 * A titled group of fields on a full-page form: a bordered card with its
 * heading and description inside, the fields, and an optional footer strip
 * for actions that belong to this group alone. Opt-in `collapsible` turns
 * the header into a toggle with a collapsed summary and error auto-expand.
 */
export function FormSection({
  title,
  description,
  children,
  actions,
  hint,
  tone,
  id,
  collapsible = false,
  defaultOpen = true,
  open: controlledOpen,
  onOpenChange,
  summary,
  invalid,
  expandSignal,
}: {
  title: ReactNode;
  description?: ReactNode;
  children: ReactNode;
  /** The anchor a form's section index links to. */
  id?: string;
  /** Buttons that act on this section alone, at the end of its footer. */
  actions?: ReactNode;
  /** Helper text at the start of the footer. */
  hint?: ReactNode;
  /** `bad` marks a section whose actions destroy data; never collapsible. */
  tone?: "bad";
  /** Allows collapsing the card to its header and optional summary. Ignored when `tone="bad"`. */
  collapsible?: boolean;
  /** Initial open state when uncontrolled. Defaults to `true`. */
  defaultOpen?: boolean;
  /** Controlled open state. */
  open?: boolean;
  /** Called when the open state changes. */
  onOpenChange?: (open: boolean) => void;
  /** Summary chips or muted line shown under the title while collapsed. */
  summary?: CollapsibleSummary;
  /** Marks the section as invalid; auto-expands on transition and shows a badge while collapsed. */
  invalid?: boolean | number;
  /** Changing signal (such as submit count) that re-expands a collapsed section while invalid. */
  expandSignal?: number;
}) {
  const autoId = useId();
  const canCollapse = Boolean(collapsible) && tone !== "bad";
  const hasError = typeof invalid === "number" ? invalid > 0 : Boolean(invalid);

  const [uncontrolledOpen, setUncontrolledOpen] = useState(defaultOpen);
  const isControlled = controlledOpen !== undefined;
  const isOpen = canCollapse ? (isControlled ? controlledOpen : uncontrolledOpen) : true;

  const setOpen = (next: boolean) => {
    if (!isControlled) setUncontrolledOpen(next);
    onOpenChange?.(next);
  };

  // Render-phase auto-expand for uncontrolled state when errors appear or repeat-submit fires.
  const [prevInvalid, setPrevInvalid] = useState(hasError);
  const [prevSignal, setPrevSignal] = useState(expandSignal);
  if (hasError !== prevInvalid || expandSignal !== prevSignal) {
    const shouldExpand = canCollapse && hasError && (!prevInvalid || expandSignal !== prevSignal);
    setPrevInvalid(hasError);
    setPrevSignal(expandSignal);
    if (shouldExpand && !isControlled && !uncontrolledOpen) {
      setUncontrolledOpen(true);
    }
  }

  const setOpenRef = useRef(setOpen);
  const onOpenChangeRef = useRef(onOpenChange);
  useEffect(() => {
    setOpenRef.current = setOpen;
    onOpenChangeRef.current = onOpenChange;
  });

  // Notify controlled parents (and onOpenChange listeners) outside render when auto-expanding.
  const effectPrevRef = useRef({ hasError, expandSignal, isOpen });
  useEffect(() => {
    const prev = effectPrevRef.current;
    effectPrevRef.current = { hasError, expandSignal, isOpen };
    if (!canCollapse) return;
    if (hasError && !prev.isOpen && (!prev.hasError || expandSignal !== prev.expandSignal)) {
      onOpenChangeRef.current?.(true);
    }
  }, [canCollapse, hasError, expandSignal, isOpen]);

  // Expand automatically when a SectionIndex anchor or initial URL hash targets this section.
  useEffect(() => {
    if (!canCollapse || !id) return;
    const expandIfTargeted = () => {
      if (window.location.hash === `#${id}`) setOpenRef.current(true);
    };
    expandIfTargeted();
    window.addEventListener("hashchange", expandIfTargeted);
    return () => window.removeEventListener("hashchange", expandIfTargeted);
  }, [canCollapse, id]);

  if (!canCollapse) {
    return (
      <section
        id={id}
        aria-labelledby={id ? `${id}-title` : undefined}
        className={cn(
          "@container mt-6 scroll-mt-20 overflow-clip rounded-lg border bg-card first:mt-0",
          tone === "bad" && "border-bad/40",
        )}
      >
        {/* Fields keep the form's measure in a wide form; a part that needs the width carries data-wide. */}
        <div className="flex flex-col gap-5 p-6 [&>*:not([data-wide])]:max-w-[42rem]">
          <div className="flex flex-col gap-1">
            <h2 id={id ? `${id}-title` : undefined} className="type-heading">
              {title}
            </h2>
            {description && <p className="max-w-[72ch] text-muted-foreground">{description}</p>}
          </div>
          {children}
        </div>
        {(actions || hint) && (
          <div
            className={cn(
              "flex min-h-14 flex-wrap items-center justify-end gap-x-4 gap-y-2 border-t bg-sunken px-6 py-3",
              tone === "bad" && "border-bad/40 bg-bad-subtle",
            )}
          >
            {hint && <div className="mr-auto text-muted-foreground">{hint}</div>}
            {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
          </div>
        )}
      </section>
    );
  }

  const titleId = id ? `${id}-title` : `${autoId}-title`;
  const summaryId = `${autoId}-summary`;
  const renderedSummary = renderSummary(summary);

  return (
    <section
      id={id}
      aria-labelledby={titleId}
      className={cn(
        "@container mt-6 scroll-mt-20 overflow-clip rounded-lg border bg-card first:mt-0",
        hasError && !isOpen && "border-bad/40",
      )}
    >
      <Collapsible open={isOpen} onOpenChange={setOpen}>
        <div className="relative flex items-center justify-between gap-4 px-6 py-4 transition-colors duration-(--duration-fast) hover:bg-muted/50">
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1">
              <h2 id={titleId} className="type-heading">
                <CollapsibleTrigger
                  type="button"
                  aria-describedby={!isOpen && renderedSummary ? summaryId : undefined}
                  className="text-left focus-visible:outline-none after:absolute after:inset-0 after:cursor-pointer focus-visible:after:rounded-lg focus-visible:after:ring-2 focus-visible:after:ring-ring focus-visible:after:ring-inset"
                >
                  {title}
                </CollapsibleTrigger>
              </h2>
              {hasError && !isOpen && (
                <span className="inline-flex items-center gap-1.5 rounded-sm bg-bad-subtle px-1.5 py-0.5 type-label text-bad-foreground">
                  <span aria-hidden className="size-1.5 rounded-full bg-bad" />
                  {typeof invalid === "number" && invalid > 1 ? `${invalid} errors` : "Needs attention"}
                </span>
              )}
            </div>
            {isOpen && description && <p className="max-w-[72ch] text-muted-foreground">{description}</p>}
            {!isOpen && renderedSummary && (
              <div id={summaryId} className="min-w-0">
                {renderedSummary}
              </div>
            )}
          </div>
          <ChevronDown
            aria-hidden
            className={cn(
              "size-4 shrink-0 text-faint transition-transform duration-(--duration-base) ease-(--ease-standard) motion-reduce:transition-none",
              isOpen && "rotate-180",
            )}
          />
        </div>
        <CollapsibleContent forceMount className="data-[state=closed]:hidden">
          {/* Fields keep the form's measure in a wide form; a part that needs the width carries data-wide. */}
          <div className="flex flex-col gap-5 border-t px-6 py-5 [&>*:not([data-wide])]:max-w-[42rem]">{children}</div>
          {(actions || hint) && (
            <div className="flex min-h-14 flex-wrap items-center justify-end gap-x-4 gap-y-2 border-t bg-sunken px-6 py-3">
              {hint && <div className="mr-auto text-muted-foreground">{hint}</div>}
              {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
            </div>
          )}
        </CollapsibleContent>
      </Collapsible>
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
  expandSignal,
  defaultOpen = false,
  children,
}: {
  title: string;
  summary?: string | ReactNode;
  invalid?: boolean | number;
  expandSignal?: number;
  defaultOpen?: boolean;
  children: ReactNode;
}) {
  const hasError = typeof invalid === "number" ? invalid > 0 : Boolean(invalid);
  const [open, setOpen] = useState(defaultOpen);
  const [wasInvalid, setWasInvalid] = useState(hasError);
  const [prevSignal, setPrevSignal] = useState(expandSignal);
  if (hasError !== wasInvalid || expandSignal !== prevSignal) {
    const shouldExpand = hasError && (!wasInvalid || expandSignal !== prevSignal);
    setWasInvalid(hasError);
    setPrevSignal(expandSignal);
    if (shouldExpand) setOpen(true);
  }
  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      className={cn("overflow-clip rounded-md border", hasError && !open && "border-bad/40")}
    >
      <CollapsibleTrigger
        type="button"
        className="group flex w-full items-center justify-between gap-3 rounded-md px-3 py-2.5 text-left transition-colors duration-(--duration-fast) hover:bg-muted/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset focus-visible:outline-none"
      >
        <span className="flex min-w-0 flex-col gap-0.5">
          <span className="flex flex-wrap items-center gap-2">
            <span className="type-label">{title}</span>
            {hasError && !open && (
              <span className="inline-flex items-center gap-1.5 rounded-sm bg-bad-subtle px-1.5 py-0.5 type-label text-bad-foreground">
                <span aria-hidden className="size-1.5 rounded-full bg-bad" />
                {typeof invalid === "number" && invalid > 1 ? `${invalid} errors` : "Needs attention"}
              </span>
            )}
          </span>
          {summary &&
            (typeof summary === "string" ? (
              <span className="truncate text-muted-foreground">{summary}</span>
            ) : (
              <span className="min-w-0 text-muted-foreground">{summary}</span>
            ))}
        </span>
        <ChevronDown
          aria-hidden
          className="size-4 shrink-0 text-faint transition-transform duration-(--duration-base) ease-(--ease-standard) group-data-[state=open]:rotate-180 motion-reduce:transition-none"
        />
      </CollapsibleTrigger>
      <CollapsibleContent forceMount className="flex flex-col gap-5 border-t px-3 py-4 data-[state=closed]:hidden">
        {children}
      </CollapsibleContent>
    </Collapsible>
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

export const { useAppForm, withForm } = createFormHook({
  fieldContext,
  formContext,
  fieldComponents: { TextField, PasswordField, NumberField, TextareaField, SwitchField, DateTimeField },
  formComponents: { SubmitButton },
});
