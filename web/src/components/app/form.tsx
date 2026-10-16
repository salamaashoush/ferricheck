import { createFormHook, createFormHookContexts } from "@tanstack/react-form";
import type { ComponentProps, ReactNode } from "react";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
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
      {description && <FieldDescription>{description}</FieldDescription>}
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
      {description && <FieldDescription>{description}</FieldDescription>}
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
      {description && <FieldDescription>{description}</FieldDescription>}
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

export const { useAppForm, withForm } = createFormHook({
  fieldContext,
  formContext,
  fieldComponents: { TextField, NumberField, TextareaField, SwitchField },
  formComponents: { SubmitButton },
});
