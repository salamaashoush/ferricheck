import type { ReactNode } from "react";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Spinner } from "#/components/ui/spinner";

export type InlineOption = { value: string; label: string; icon?: ReactNode };

/**
 * A value edited where it is read: it looks like the value, with a chevron,
 * until it is hovered or opened, and it saves as it changes. The text lines
 * up with the label above it, as a KeyValue value does.
 */
export function InlineSelect({
  label,
  value,
  options,
  onChange,
  pending,
  disabled,
}: {
  /** The accessible name, the label the row shows. */
  label: string;
  value: string;
  options: InlineOption[];
  onChange: (value: string) => void;
  pending?: boolean;
  disabled?: boolean;
}) {
  return (
    <Select value={value} onValueChange={onChange} disabled={disabled || pending}>
      <SelectTrigger
        size="sm"
        aria-label={label}
        aria-busy={pending || undefined}
        className="-mx-2 w-[calc(100%+1rem)] border-transparent bg-transparent px-2 shadow-none hover:bg-muted data-[state=open]:bg-muted disabled:opacity-100 dark:bg-transparent dark:hover:bg-muted"
      >
        <SelectValue />
        {pending && <Spinner className="ml-auto" />}
      </SelectTrigger>
      <SelectContent>
        {options.map((option) => (
          <SelectItem key={option.value} value={option.value}>
            {option.icon}
            {option.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
