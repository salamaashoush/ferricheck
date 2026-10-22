import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";

export type TlsValues = { caBundle: string; clientCert: string; clientKey: string };

const NONE = "none";

/** The name in a value that is one `{{NAME}}` reference. */
function secretOf(value: string): string | undefined {
  return /^\s*\{\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}\}\s*$/.exec(value)?.[1];
}

/**
 * A private CA to trust and a client certificate to present. Certificates
 * are public, so they can be pasted; the private key is always a secret.
 */
export function TlsFields({
  id,
  value,
  onChange,
  secretNames,
  invalid,
}: {
  id: string;
  value: TlsValues;
  onChange: (value: TlsValues) => void;
  secretNames: readonly string[];
  invalid?: boolean;
}) {
  const key = secretOf(value.clientKey);
  return (
    <div className="grid gap-4 md:grid-cols-2">
      <Field>
        <FieldLabel htmlFor={`${id}-ca`}>Trusted CA</FieldLabel>
        <Textarea
          id={`${id}-ca`}
          rows={3}
          spellCheck={false}
          placeholder={"-----BEGIN CERTIFICATE-----\nor {{CORP_CA}}"}
          className="max-h-40 font-mono text-xs"
          value={value.caBundle}
          aria-invalid={invalid}
          onChange={(e) => onChange({ ...value, caBundle: e.target.value })}
        />
        <FieldDescription>
          Trusted beside the public authorities, for services your company's CA signed. PEM, or a secret as{" "}
          <code>{"{{NAME}}"}</code>.
        </FieldDescription>
      </Field>
      <Field>
        <FieldLabel htmlFor={`${id}-cert`}>Client certificate</FieldLabel>
        <Textarea
          id={`${id}-cert`}
          rows={3}
          spellCheck={false}
          placeholder={"-----BEGIN CERTIFICATE-----\nor {{CLIENT_CERT}}"}
          className="max-h-40 font-mono text-xs"
          value={value.clientCert}
          aria-invalid={invalid}
          onChange={(e) => onChange({ ...value, clientCert: e.target.value })}
        />
        <FieldDescription>Presented to servers that ask for one (mutual TLS).</FieldDescription>
      </Field>
      <Field>
        <FieldLabel htmlFor={`${id}-key`}>Client key</FieldLabel>
        <Select
          value={key ?? NONE}
          onValueChange={(name) => onChange({ ...value, clientKey: name === NONE ? "" : `{{${name}}}` })}
        >
          <SelectTrigger id={`${id}-key`} aria-invalid={invalid} className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={NONE}>No client certificate</SelectItem>
            {key && !secretNames.includes(key) && <SelectItem value={key}>{key}</SelectItem>}
            {secretNames.map((name) => (
              <SelectItem key={name} value={name}>
                {name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <FieldDescription>The certificate's private key, stored under Secrets.</FieldDescription>
      </Field>
    </div>
  );
}
