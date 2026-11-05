import { KeyRound } from "lucide-react";
import type { KeptSecret, SecretChoice } from "#/components/app/recorder/secrets";
import { PROJECT_WIDE, typedWhere } from "#/components/app/recorder/secrets";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Environment = { id: string; name: string };

function EnvironmentSelect({
  label,
  value,
  environments,
  onChange,
}: {
  label: string;
  value: string;
  environments: Environment[];
  onChange: (environmentId: string) => void;
}) {
  if (environments.length === 0) return null;
  return (
    <Select value={value || "project"} onValueChange={(next) => onChange(next === "project" ? PROJECT_WIDE : next)}>
      <SelectTrigger size="sm" aria-label={label} className="w-48">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        <SelectItem value="project">Every environment</SelectItem>
        {environments.map((environment) => (
          <SelectItem key={environment.id} value={environment.id}>
            {environment.name} only
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

/**
 * Where a check made from a recording reads each secret the recording kept
 * out of its spec: the recorded value saved as a project secret, one of the
 * project's secrets, or a value typed here.
 */
export function SecretChoices({
  secrets,
  choices,
  onChange,
  maySave,
  projectSecrets,
  environments,
}: {
  secrets: KeptSecret[];
  choices: Record<string, SecretChoice>;
  onChange: (name: string, choice: SecretChoice) => void;
  /** The reader may save a recorded value as a project secret. */
  maySave: boolean;
  /** The names of the secrets the project's checks read. */
  projectSecrets: string[];
  environments: Environment[];
}) {
  return (
    <ul aria-label="Recorded secrets" className="divide-y rounded-lg border bg-card">
      {secrets.map((secret) => {
        const choice = choices[secret.name];
        if (!choice) return null;
        return (
          <li key={secret.name} className="flex flex-col gap-2 px-3 py-3">
            <div className="flex min-w-0 items-center gap-3">
              <KeyRound className="size-4 shrink-0 text-faint" aria-hidden />
              <code className="font-mono type-meta">{secret.name}</code>
              <span className="min-w-0 truncate type-meta text-muted-foreground">{typedWhere(secret)}</span>
            </div>
            <div className="flex flex-wrap items-center gap-2 pl-7">
              <Select
                value={choice.how}
                onValueChange={(how) =>
                  onChange(
                    secret.name,
                    how === "save"
                      ? { how, environmentId: PROJECT_WIDE }
                      : how === "existing"
                        ? { how, name: projectSecrets.includes(secret.name) ? secret.name : "" }
                        : { how: "type", value: "", environmentId: PROJECT_WIDE },
                  )
                }
              >
                <SelectTrigger size="sm" aria-label={`Where ${secret.name} comes from`} className="w-60">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {maySave && <SelectItem value="save">Save the recorded value</SelectItem>}
                  <SelectItem value="existing" disabled={projectSecrets.length === 0}>
                    Use one of the project's secrets
                  </SelectItem>
                  <SelectItem value="type">Type a value</SelectItem>
                </SelectContent>
              </Select>
              {choice.how === "save" && (
                <EnvironmentSelect
                  label={`Where ${secret.name} is saved`}
                  value={choice.environmentId}
                  environments={environments}
                  onChange={(environmentId) => onChange(secret.name, { ...choice, environmentId })}
                />
              )}
              {choice.how === "existing" && (
                <Select value={choice.name} onValueChange={(name) => onChange(secret.name, { how: "existing", name })}>
                  <SelectTrigger size="sm" aria-label={`The secret ${secret.name} reads`} className="w-60 font-mono">
                    <SelectValue placeholder="Choose a secret" />
                  </SelectTrigger>
                  <SelectContent>
                    {projectSecrets.map((name) => (
                      <SelectItem key={name} value={name} className="font-mono">
                        {name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
              {choice.how === "type" && (
                <>
                  <Input
                    type="password"
                    aria-label={`The value of ${secret.name}`}
                    autoComplete="new-password"
                    className="h-8 w-60"
                    value={choice.value}
                    onChange={(event) => onChange(secret.name, { ...choice, value: event.target.value })}
                  />
                  <EnvironmentSelect
                    label={`Where ${secret.name} is saved`}
                    value={choice.environmentId}
                    environments={environments}
                    onChange={(environmentId) => onChange(secret.name, { ...choice, environmentId })}
                  />
                </>
              )}
            </div>
          </li>
        );
      })}
    </ul>
  );
}
