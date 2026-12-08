import { useState } from "react";
import { KeyRound } from "lucide-react";
import type { Schemas } from "#/api/client";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

export type KeptSecret = Schemas["KeptSecret"];

const NAME = /^[A-Z_][A-Z0-9_]{0,63}$/;

/** Whether `name` is one `process.env` reads a recorded secret by. */
export const isSecretName = (name: string) => NAME.test(name);

/**
 * A field's label as the name a secret typed into it is read by, as the
 * recorder makes one: upper-case ASCII letters and digits, every other run
 * an underscore, a leading digit after an underscore.
 */
export function secretName(label: string | undefined): string {
  const name = (label ?? "")
    .replace(/[a-z]/g, (letter) => letter.toUpperCase())
    .replace(/[^A-Z0-9]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, 64);
  if (!name) return "SECRET";
  return /^[0-9]/.test(name) ? `_${name}`.slice(0, 64) : name;
}

/** What a person calls the field a recorded step found: its locator's label or accessible name. */
export function fieldOf(action: Record<string, unknown>): string | undefined {
  const locator = typeof action.locator === "string" ? action.locator : undefined;
  if (!locator) return typeof action.selector === "string" ? action.selector : undefined;
  const named = /name: (['"`])((?:\\.|(?!\1).)*)\1/.exec(locator) ?? /\((['"`])((?:\\.|(?!\1).)*)\1/.exec(locator);
  return named?.[2] !== undefined ? named[2].replace(/\\(.)/g, "$1") : locator;
}

/** Whether a recorded step typed a value the spec still holds. */
export function typesAValue(action: Record<string, unknown>): boolean {
  return action.type === "fill" && typeof action.value === "string" && action.value !== "" && !action.secret;
}

/** Where a kept secret was typed, as a sentence's end: "from the field 'Password' on shop.example.com". */
export function typedWhere(secret: KeptSecret): string {
  const field = secret.field ? `the field '${secret.field}'` : "a field";
  return secret.host ? `from ${field} on ${secret.host}` : `from ${field}`;
}

/** A row's button that makes the value a step typed a secret. */
export function TreatAsSecretButton({ label, onClick }: { label?: string; onClick: () => void }) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          type="button"
          variant="ghost"
          size="icon-sm"
          aria-label={label ? `Treat the value typed into ${label} as secret` : "Treat as secret"}
          onClick={onClick}
        >
          <KeyRound />
        </Button>
      </TooltipTrigger>
      <TooltipContent>Treat as secret</TooltipContent>
    </Tooltip>
  );
}

/**
 * Names the value a step typed as a secret: the step, and every other
 * typing the same value, read it from `process.env` instead, and the value
 * stays with the recording, never shown. Keyed by the step it is for, so
 * each opens with that field's name.
 */
export function TreatAsSecretDialog({
  open,
  onOpenChange,
  field,
  onKeep,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  field?: string;
  onKeep: (name: string) => Promise<unknown> | unknown;
}) {
  const [name, setName] = useState(secretName(field));
  const valid = isSecretName(name);
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      size="sm"
      title="Treat as secret"
      description={`The value typed into ${field ? `'${field}'` : "this field"} leaves the steps: they read it from process.env, and it is kept sealed with the recording until a check made from it uses it.`}
      submitLabel="Keep it out"
      errorTitle="Value not kept out"
      submitDisabled={!valid}
      onSubmit={() => onKeep(name)}
    >
      <Field>
        <FieldLabel htmlFor="secret-name">Name</FieldLabel>
        <DialogField
          name="name"
          description={
            valid ? (
              <>
                Read as <code className="font-mono">process.env.{name}</code>.
              </>
            ) : (
              "Upper-case letters, digits and underscores, not starting with a digit."
            )
          }
        >
          {(error) => (
            <Input
              id="secret-name"
              className="font-mono"
              value={name}
              onChange={(event) => setName(event.target.value.toUpperCase())}
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error) || !valid || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

/** The secrets a recording kept out of its spec, by name and where each was typed. */
export function KeptSecrets({ secrets }: { secrets: KeptSecret[] }) {
  return (
    <ul aria-label="Kept out of the spec" className="divide-y rounded-lg border bg-card">
      {secrets.map((secret) => (
        <li key={secret.name} className="flex min-h-11 items-center gap-3 px-3 py-2">
          <KeyRound className="size-4 shrink-0 text-faint" aria-hidden />
          <code className="font-mono type-meta">{secret.name}</code>
          <span className="min-w-0 truncate type-meta text-muted-foreground">{typedWhere(secret)}</span>
        </li>
      ))}
    </ul>
  );
}

/** Where a check made from a recording reads one of its secrets from. */
export type SecretChoice =
  | { how: "save"; environmentId: string }
  | { how: "existing"; name: string }
  | { how: "type"; value: string; environmentId: string };

/** "" in an environment select: the project's own value, every environment's. */
export const PROJECT_WIDE = "";

/** The choice each secret starts with: the project's secret of its name, else the recorded value where it may be saved. */
export function defaultChoice(name: string, secrets: string[], maySave: boolean): SecretChoice {
  if (secrets.includes(name)) return { how: "existing", name };
  return maySave
    ? { how: "save", environmentId: PROJECT_WIDE }
    : { how: "type", value: "", environmentId: PROJECT_WIDE };
}

/** Why a choice cannot be carried out yet, if it cannot. */
export function choiceMissing(name: string, choice: SecretChoice): string | undefined {
  if (choice.how === "existing" && !choice.name) return `Choose the secret ${name} reads.`;
  if (choice.how === "type" && !choice.value) return `Type the value ${name} reads.`;
  return undefined;
}

/** `script` reading `process.env.<to>` wherever it read `process.env.<from>`. */
export function renamed(script: string, from: string, to: string): string {
  return script.replace(new RegExp(`process\\.env\\.${from}\\b`, "g"), `process.env.${to}`);
}
