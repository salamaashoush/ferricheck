import { Plus, Trash2 } from "lucide-react";
import type { AnyFieldMeta } from "@tanstack/react-form";
import { Button } from "#/components/ui/button";
import { FieldError } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import type { Header } from "#/components/app/check-form/values";
import { useRowKeys } from "#/hooks/use-row-keys";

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
