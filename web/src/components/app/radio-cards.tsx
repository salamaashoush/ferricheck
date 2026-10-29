import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldLabel,
  FieldLegend,
  FieldSet,
  FieldTitle,
} from "#/components/ui/field";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";

export type RadioCardOption<T extends string> = {
  value: T;
  title: string;
  description?: ReactNode;
  icon?: LucideIcon;
  disabled?: boolean;
};

/**
 * Two to six mutually exclusive options as bordered tiles, each a title and
 * an optional sentence: for choices whose consequences need saying, where a
 * select would hide them. Arrow keys move between tiles.
 */
export function RadioCards<T extends string>({
  legend,
  name,
  value,
  onValueChange,
  options,
  columns = 1,
  disabled,
  hideLegend = false,
}: {
  legend: string;
  /** For a card whose title already names the choice; the legend stays for screen readers. */
  hideLegend?: boolean;
  name: string;
  value: T;
  onValueChange: (value: T) => void;
  options: RadioCardOption<T>[];
  columns?: 1 | 2 | 3;
  disabled?: boolean;
}) {
  return (
    <FieldSet disabled={disabled}>
      <FieldLegend variant="label" className={hideLegend ? "sr-only" : undefined}>
        {legend}
      </FieldLegend>
      <RadioGroup
        name={name}
        value={value}
        onValueChange={(next) => onValueChange(next as T)}
        className={cn("grid gap-3", columns === 2 && "sm:grid-cols-2", columns === 3 && "sm:grid-cols-3")}
      >
        {options.map((option) => {
          const id = `${name}-${option.value}`;
          return (
            <FieldLabel key={option.value} htmlFor={id} className="cursor-pointer">
              <Field orientation="horizontal" className="items-start" data-disabled={option.disabled || undefined}>
                {option.icon && <option.icon aria-hidden className="mt-0.5 size-4 shrink-0 text-muted-foreground" />}
                <FieldContent>
                  <FieldTitle>{option.title}</FieldTitle>
                  {option.description && <FieldDescription>{option.description}</FieldDescription>}
                </FieldContent>
                <RadioGroupItem value={option.value} id={id} disabled={option.disabled} />
              </Field>
            </FieldLabel>
          );
        })}
      </RadioGroup>
    </FieldSet>
  );
}
