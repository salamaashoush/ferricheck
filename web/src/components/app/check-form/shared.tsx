import { Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import type { AnyFieldMeta } from "@tanstack/react-form";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Textarea } from "#/components/ui/textarea";
import type { Header } from "#/components/app/check-form/values";
import { useRowKeys } from "#/hooks/use-row-keys";

export function numberOrUndefined(text: string): number | undefined {
  if (text.trim() === "") return undefined;
  const value = Number(text);
  return Number.isFinite(value) ? value : undefined;
}

/** Comma- or newline-separated token list (headers, class names, tool names). */
export function TokenListInput({
  id,
  values,
  onChange,
  placeholder,
  ariaLabel,
  invalid,
}: {
  id?: string;
  values: string[];
  onChange: (values: string[]) => void;
  placeholder?: string;
  ariaLabel?: string;
  invalid?: boolean;
}) {
  const [text, setText] = useState(() => values.join(", "));
  const parse = (raw: string) =>
    raw
      .split(/[\n,]+/)
      .map((item) => item.trim())
      .filter(Boolean);
  return (
    <Input
      id={id}
      aria-label={ariaLabel}
      aria-invalid={invalid}
      placeholder={placeholder}
      className="font-mono text-xs"
      value={text}
      onChange={(e) => {
        const next = e.target.value;
        setText(next);
        onChange(parse(next));
      }}
      onBlur={() => {
        const parsed = parse(text);
        onChange(parsed);
        setText(parsed.join(", "));
      }}
    />
  );
}

/** One entry per line, preserving commas and spaces inside each entry. */
export function LineListInput({
  id,
  values,
  onChange,
  placeholder,
  ariaLabel,
  invalid,
}: {
  id?: string;
  values: string[];
  onChange: (values: string[]) => void;
  placeholder?: string;
  ariaLabel?: string;
  invalid?: boolean;
}) {
  const [text, setText] = useState(() => values.join("\n"));
  const parse = (raw: string) => raw.split("\n").filter((line) => line.length > 0);
  return (
    <Textarea
      id={id}
      aria-label={ariaLabel}
      aria-invalid={invalid}
      placeholder={placeholder}
      rows={3}
      className="font-mono text-xs"
      value={text}
      onChange={(e) => {
        const next = e.target.value;
        setText(next);
        onChange(parse(next));
      }}
    />
  );
}

/** A field's errors, whether or not it was touched: the server reports on fields nobody edited. */
export function Errors({ meta }: { meta: AnyFieldMeta }) {
  if (meta.errors.length === 0) return null;
  return (
    <FieldError
      errors={meta.errors.map((error: unknown) =>
        typeof error === "string" ? { message: error } : (error as { message?: string }),
      )}
    />
  );
}

/** Name and value rows for request headers. */
export function HeaderRows({
  label,
  headers,
  onChange,
  namePlaceholder = "Authorization",
  valuePlaceholder = "Bearer {{API_TOKEN}}",
  nameOf = (text: string) => text,
}: {
  label: string;
  headers: Header[];
  onChange: (headers: Header[]) => void;
  namePlaceholder?: string;
  valuePlaceholder?: string;
  /** Normalizes a name as it is typed. */
  nameOf?: (text: string) => string;
}) {
  const keys = useRowKeys(headers);
  const update = (index: number, patch: Partial<Header>) =>
    onChange(headers.map((header, i) => (i === index ? { ...header, ...patch } : header)));
  return (
    <div className="flex flex-col gap-2">
      {headers.map((header, index) => (
        <div key={keys[index]} className="flex gap-2">
          <Input
            aria-label={`${label} ${index + 1} name`}
            placeholder={namePlaceholder}
            className="w-2/5 font-mono text-xs"
            value={header.name}
            onChange={(e) => update(index, { name: nameOf(e.target.value) })}
          />
          <Input
            aria-label={`${label} ${index + 1} value`}
            placeholder={valuePlaceholder}
            className="flex-1 font-mono text-xs"
            value={header.value}
            onChange={(e) => update(index, { value: e.target.value })}
          />
          <Button
            type="button"
            variant="ghost"
            size="icon"
            onClick={() => onChange(headers.filter((_, i) => i !== index))}
            aria-label={`Remove ${label.toLowerCase()} ${index + 1}`}
          >
            <Trash2 />
          </Button>
        </div>
      ))}
      <Button
        type="button"
        variant="outline"
        size="sm"
        className="w-fit"
        onClick={() => onChange([...headers, { name: "", value: "" }])}
      >
        <Plus /> {label}
      </Button>
    </div>
  );
}

export const INTERVALS = [
  [30, "30 seconds"],
  [60, "1 minute"],
  [120, "2 minutes"],
  [300, "5 minutes"],
  [600, "10 minutes"],
  [900, "15 minutes"],
  [1800, "30 minutes"],
  [3600, "1 hour"],
  [21_600, "6 hours"],
  [86_400, "1 day"],
] as const;
