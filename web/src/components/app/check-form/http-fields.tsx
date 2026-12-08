import { Plus, Trash2 } from "lucide-react";
import { CodeEditor } from "#/components/app/code/code-editor";
import { withForm } from "#/components/app/form";
import { Errors, HeaderRows } from "#/components/app/check-form/shared";
import { TlsFields } from "#/components/app/tls-fields";
import { BODILESS, defaults } from "#/components/app/check-form/values";
import type { Assertion } from "#/components/app/check-form/values";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { useRowKeys } from "#/hooks/use-row-keys";
import { languageOf } from "#/components/app/code/syntax";

type Comparison = Assertion["comparison"];

type SourceOption = {
  value: Assertion["source"];
  label: string;
  property?: string;
  comparisons: readonly [Comparison, ...Comparison[]];
};

const TEXT_COMPARISONS: readonly [Comparison, ...Comparison[]] = [
  "contains",
  "not_contains",
  "matches",
  "equals",
  "not_equals",
];

export const DNS_SOURCES: readonly [SourceOption, ...SourceOption[]] = [
  {
    value: "records",
    label: "Records",
    comparisons: ["contains", "not_contains", "matches", "equals", "is_empty", "not_empty"],
  },
  { value: "record_count", label: "Record count", comparisons: ["greater_than", "less_than", "equals"] },
  { value: "response_time", label: "Response time (ms)", comparisons: ["less_than", "greater_than"] },
];

export const SSL_SOURCES: readonly [SourceOption, ...SourceOption[]] = [
  { value: "cert_expiry_days", label: "Expires in (days)", comparisons: ["greater_than", "less_than"] },
  { value: "cert_issuer", label: "Issuer", comparisons: TEXT_COMPARISONS },
  { value: "cert_subject", label: "Subject", comparisons: TEXT_COMPARISONS },
  { value: "cert_names", label: "Names covered", comparisons: ["contains", "not_contains", "matches"] },
  { value: "tls_protocol", label: "TLS protocol", comparisons: ["equals", "not_equals", "contains"] },
  { value: "response_time", label: "Handshake time (ms)", comparisons: ["less_than", "greater_than"] },
];

export const TCP_SOURCES: readonly [SourceOption, ...SourceOption[]] = [
  {
    value: "response",
    label: "Response text",
    comparisons: ["contains", "not_contains", "matches", "equals", "is_empty", "not_empty"],
  },
  {
    value: "response_bytes",
    label: "Response bytes (hex)",
    comparisons: ["contains", "not_contains", "matches", "equals", "is_empty", "not_empty"],
  },
  { value: "connect_time", label: "Connect time (ms)", comparisons: ["less_than", "greater_than"] },
  { value: "response_time", label: "Total time (ms)", comparisons: ["less_than", "greater_than"] },
];

export const HTTP_SOURCES: readonly [SourceOption, ...SourceOption[]] = [
  { value: "status_code", label: "Status code", comparisons: ["equals", "not_equals", "less_than", "greater_than"] },
  { value: "response_time", label: "Response time (ms)", comparisons: ["less_than", "greater_than"] },
  { value: "timing_dns", label: "DNS lookup (ms)", comparisons: ["less_than", "greater_than"] },
  { value: "timing_connect", label: "TCP connect (ms)", comparisons: ["less_than", "greater_than"] },
  { value: "timing_tls", label: "TLS handshake (ms)", comparisons: ["less_than", "greater_than"] },
  { value: "timing_ttfb", label: "Time to first byte (ms)", comparisons: ["less_than", "greater_than"] },
  {
    value: "header",
    label: "Header",
    property: "Header name",
    comparisons: ["equals", "not_equals", "contains", "not_contains", "matches", "is_empty", "not_empty"],
  },
  {
    value: "json_body",
    label: "JSON body",
    property: "$.path",
    comparisons: [
      "equals",
      "not_equals",
      "less_than",
      "greater_than",
      "contains",
      "not_contains",
      "matches",
      "matches_schema",
      "is_empty",
      "not_empty",
    ],
  },
  {
    value: "body",
    label: "Body text",
    comparisons: ["contains", "not_contains", "matches", "matches_schema", "equals", "is_empty", "not_empty"],
  },
  { value: "cert_expiry_days", label: "Certificate expires in (days)", comparisons: ["greater_than", "less_than"] },
];

export const TOOL_CALL_SOURCES: readonly [SourceOption, ...SourceOption[]] = [
  {
    value: "body",
    label: "Output text",
    comparisons: ["contains", "not_contains", "matches", "equals", "is_empty", "not_empty"],
  },
  {
    value: "json_body",
    label: "JSON output",
    property: "$.path",
    comparisons: [
      "equals",
      "not_equals",
      "less_than",
      "greater_than",
      "contains",
      "not_contains",
      "matches",
      "is_empty",
      "not_empty",
    ],
  },
  { value: "response_time", label: "Call duration (ms)", comparisons: ["less_than", "greater_than"] },
];

const COMPARISON_LABEL: Record<Comparison, string> = {
  equals: "equals",
  not_equals: "does not equal",
  less_than: "is less than",
  greater_than: "is greater than",
  contains: "contains",
  not_contains: "does not contain",
  matches: "matches regex",
  matches_schema: "matches JSON schema",
  is_empty: "is empty",
  not_empty: "is not empty",
};

const METHODS = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/** The assertions table: one row per rule, the comparison offered only where it makes sense. */
export function AssertionRows({
  assertions,
  onChange,
  sources = HTTP_SOURCES,
}: {
  assertions: Assertion[];
  onChange: (assertions: Assertion[]) => void;
  sources?: readonly [SourceOption, ...SourceOption[]];
}) {
  const keys = useRowKeys(assertions);
  const update = (index: number, patch: Partial<Assertion>) =>
    onChange(assertions.map((a, i) => (i === index ? { ...a, ...patch } : a)));
  return (
    <div className="flex flex-col gap-2">
      {assertions.map((assertion, index) => {
        const source = sources.find((s) => s.value === assertion.source) ?? sources[0];
        const needsTarget = !["is_empty", "not_empty"].includes(assertion.comparison);
        return (
          <div key={keys[index]} className="flex flex-wrap gap-2">
            <Select
              value={assertion.source}
              onValueChange={(value) => {
                const next = sources.find((s) => s.value === value) ?? sources[0];
                update(index, {
                  source: next.value,
                  comparison: next.comparisons.includes(assertion.comparison)
                    ? assertion.comparison
                    : next.comparisons[0],
                  property: next.property ? (assertion.property ?? "") : null,
                });
              }}
            >
              <SelectTrigger aria-label={`Assertion ${index + 1} source`} className="w-48">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {sources.map((s) => (
                  <SelectItem key={s.value} value={s.value}>
                    {s.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {source.property && (
              <Input
                aria-label={`Assertion ${index + 1} ${source.property}`}
                className="w-36 font-mono text-xs"
                placeholder={source.property}
                value={assertion.property ?? ""}
                onChange={(e) => update(index, { property: e.target.value })}
              />
            )}
            <Select
              value={assertion.comparison}
              onValueChange={(value) => update(index, { comparison: value as Comparison })}
            >
              <SelectTrigger aria-label={`Assertion ${index + 1} comparison`} className="w-40">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {source.comparisons.map((c) => (
                  <SelectItem key={c} value={c}>
                    {COMPARISON_LABEL[c]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {needsTarget && (
              <Input
                aria-label={`Assertion ${index + 1} target`}
                className="w-28 flex-1 font-mono text-xs"
                value={assertion.target ?? ""}
                onChange={(e) => update(index, { target: e.target.value })}
              />
            )}
            <Button
              type="button"
              variant="ghost"
              size="icon"
              onClick={() => onChange(assertions.filter((_, i) => i !== index))}
              aria-label={`Remove assertion ${index + 1}`}
            >
              <Trash2 />
            </Button>
          </div>
        );
      })}
      <Button
        type="button"
        variant="outline"
        size="sm"
        className="w-fit"
        onClick={() =>
          onChange([
            ...assertions,
            sources === HTTP_SOURCES
              ? { source: "status_code", comparison: "equals", target: "200" }
              : { source: sources[0].value, comparison: sources[0].comparisons[0], target: "" },
          ])
        }
      >
        <Plus /> Assertion
      </Button>
    </div>
  );
}

function count(n: number) {
  return n > 0 ? <span className="tabular-nums text-faint">{n}</span> : null;
}

export const HttpFields = withForm({
  defaultValues: defaults([]),
  props: { variables: [] as readonly string[], secretNames: [] as readonly string[] },
  render: function HttpFields({ form, variables, secretNames }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 @xl:grid-cols-[112px_1fr]">
          <form.Field name="http.method">
            {(field) => (
              <Field>
                <FieldLabel>Method</FieldLabel>
                <Select value={field.state.value} onValueChange={field.handleChange}>
                  <SelectTrigger aria-label="Method">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {METHODS.map((method) => (
                      <SelectItem key={method} value={method}>
                        {method}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.AppField name="http.url">
            {(field) => (
              <field.TextField
                label="URL"
                placeholder="https://api.example.com/health"
                className="font-mono text-xs"
                description="Use {{NAME}} to insert a secret or variable, such as {{BASE_URL}}/health."
              />
            )}
          </form.AppField>
        </div>

        <form.Subscribe
          selector={(state) =>
            [state.values.http.method, state.values.http.headers.length, state.values.http.assertions.length] as const
          }
        >
          {([method, headerCount, assertionCount]) => (
            <Tabs defaultValue="assertions">
              <TabsList variant="line" className="-mx-1">
                <TabsTrigger value="assertions">Assertions {count(assertionCount)}</TabsTrigger>
                <TabsTrigger value="headers">Headers {count(headerCount)}</TabsTrigger>
                <TabsTrigger value="body">Body</TabsTrigger>
                <TabsTrigger value="options">Options</TabsTrigger>
              </TabsList>
              <TabsContent value="assertions" className="mt-3 flex flex-col gap-2">
                <p className="text-muted-foreground">The check fails when any of these does not hold.</p>
                <form.Field name="http.assertions">
                  {(field) => (
                    <>
                      <AssertionRows assertions={field.state.value} onChange={field.handleChange} />
                      <Errors meta={field.state.meta} />
                    </>
                  )}
                </form.Field>
              </TabsContent>
              <TabsContent value="headers" className="mt-3">
                <form.Field name="http.headers">
                  {(field) => (
                    <>
                      <HeaderRows label="Header" headers={field.state.value} onChange={field.handleChange} />
                      <Errors meta={field.state.meta} />
                    </>
                  )}
                </form.Field>
              </TabsContent>
              <TabsContent value="body" className="mt-3">
                {BODILESS.includes(method) ? (
                  <p className="text-muted-foreground">
                    {method} requests carry no body. Pick POST, PUT or PATCH to send one.
                  </p>
                ) : (
                  <form.Field name="http.body">
                    {(field) => (
                      <form.Subscribe selector={(state) => state.values.http.headers}>
                        {(headers) => (
                          <Field>
                            <FieldLabel htmlFor="http-body" className="sr-only">
                              Body
                            </FieldLabel>
                            <CodeEditor
                              id="http-body"
                              language={languageOf(
                                headers.find((h) => h.name.trim().toLowerCase() === "content-type")?.value,
                                field.state.value,
                              )}
                              value={field.state.value}
                              onChange={field.handleChange}
                              variables={variables}
                              secrets={secretNames}
                              lineNumbers={false}
                              aria-invalid={field.state.meta.errors.length > 0}
                              className="h-48"
                            />
                            <FieldDescription>
                              Type <code>{"{{"}</code> to insert a secret or variable. The language follows the
                              Content-Type header.
                            </FieldDescription>
                            <Errors meta={field.state.meta} />
                          </Field>
                        )}
                      </form.Subscribe>
                    )}
                  </form.Field>
                )}
              </TabsContent>
              <TabsContent value="options" className="mt-3 grid gap-4 @xl:grid-cols-2">
                <form.Field name="http.followRedirects">
                  {(field) => (
                    <Field orientation="horizontal">
                      <Switch id="follow" checked={field.state.value} onCheckedChange={field.handleChange} />
                      <FieldLabel htmlFor="follow">Follow redirects</FieldLabel>
                    </Field>
                  )}
                </form.Field>
                <form.Field name="http.verifyTls">
                  {(field) => (
                    <Field orientation="horizontal">
                      <Switch id="verify" checked={field.state.value} onCheckedChange={field.handleChange} />
                      <FieldLabel htmlFor="verify">Verify TLS certificates</FieldLabel>
                    </Field>
                  )}
                </form.Field>
                <form.Field name="http.tls">
                  {(field) => (
                    <div className="flex flex-col gap-2 @xl:col-span-2">
                      <TlsFields
                        id="http-tls"
                        value={field.state.value}
                        onChange={field.handleChange}
                        secretNames={secretNames}
                        invalid={field.state.meta.errors.length > 0}
                      />
                      <p className="type-meta text-faint">
                        Left blank, a private location's own CA and client certificate apply.
                      </p>
                      <Errors meta={field.state.meta} />
                    </div>
                  )}
                </form.Field>
              </TabsContent>
            </Tabs>
          )}
        </form.Subscribe>
      </FieldGroup>
    );
  },
});
