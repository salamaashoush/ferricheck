import { SCOPE_GROUPS } from "#/lib/scopes";
import type { Scope } from "#/lib/scopes";
import { Checkbox } from "#/components/ui/checkbox";

/** Scope checkboxes by group. Scopes outside `allowed` show but cannot be
 * picked, so a person sees what their role keeps from them; `blocked`
 * says why. `forAgent` describes each scope by what it lets an agent do. */
export function ScopePicker({
  value,
  onChange,
  allowed,
  blocked = "Your role here does not include this.",
  forAgent = false,
  idPrefix = "scope",
}: {
  value: Scope[];
  onChange: (scopes: Scope[]) => void;
  allowed?: Scope[];
  blocked?: string;
  forAgent?: boolean;
  idPrefix?: string;
}) {
  return (
    <div className="divide-y rounded-md border">
      {SCOPE_GROUPS.map((group) => (
        <div key={group.label} className="grid gap-x-4 gap-y-2 px-3 py-2.5 sm:grid-cols-[112px_1fr]">
          <span className="type-label text-faint sm:pt-0.5">{group.label}</span>
          <div className="flex flex-col gap-2">
            {group.scopes.map((scope) => {
              const id = `${idPrefix}-${scope.value}`;
              const disabled = allowed !== undefined && !allowed.includes(scope.value);
              return (
                <div key={scope.value} className="flex items-start gap-3">
                  <Checkbox
                    id={id}
                    aria-describedby={`${id}-description`}
                    className="mt-0.5"
                    disabled={disabled}
                    checked={value.includes(scope.value)}
                    onCheckedChange={(checked) =>
                      onChange(checked ? [...value, scope.value] : value.filter((s) => s !== scope.value))
                    }
                  />
                  <div className="flex min-w-0 flex-col gap-0.5">
                    <label
                      htmlFor={id}
                      className={disabled ? "font-mono type-meta text-faint" : "cursor-pointer font-mono type-meta"}
                    >
                      {scope.value}
                    </label>
                    <span id={`${id}-description`} className="text-muted-foreground">
                      {disabled ? blocked : forAgent ? (scope.agent ?? scope.description) : scope.description}
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      ))}
    </div>
  );
}
