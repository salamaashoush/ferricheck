import { CodeEditor } from "#/components/app/code/code-editor";
import { Errors, HeaderRows, LineListInput, numberOrUndefined } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import type { LlmProviderFormat } from "#/components/app/check-form/values";
import { withForm } from "#/components/app/form";
import { TlsFields } from "#/components/app/tls-fields";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { Textarea } from "#/components/ui/textarea";

const FORMATS: { value: LlmProviderFormat; label: string }[] = [
  { value: "openai_chat", label: "OpenAI Chat Completions" },
  { value: "anthropic_messages", label: "Anthropic Messages" },
  { value: "custom_json", label: "Custom JSON payload" },
];

function count(n: number) {
  return n > 0 ? <span className="tabular-nums text-faint">{n}</span> : null;
}

export const LlmFields = withForm({
  defaultValues: defaults([]),
  props: { variables: [] as readonly string[], secretNames: [] as readonly string[] },
  render: function LlmFields({ form, variables, secretNames }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 @xl:grid-cols-[220px_1fr]">
          <form.Field name="llm.providerFormat">
            {(field) => (
              <Field>
                <FieldLabel>Provider format</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as LlmProviderFormat)}>
                  <SelectTrigger aria-label="Provider format">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {FORMATS.map((format) => (
                      <SelectItem key={format.value} value={format.value}>
                        {format.label}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
          <form.AppField name="llm.url">
            {(field) => (
              <field.TextField
                label="Endpoint URL"
                placeholder="https://api.openai.com/v1/chat/completions"
                className="font-mono text-xs"
                description="Supports {{NAME}} variables and secrets."
              />
            )}
          </form.AppField>
        </div>

        <form.Subscribe selector={(state) => state.values.llm.providerFormat}>
          {(format) => (
            <>
              {format !== "custom_json" && (
                <div className="grid gap-2 @xl:grid-cols-[1fr_140px_140px]">
                  <form.AppField name="llm.model">
                    {(field) => (
                      <field.TextField
                        label="Model"
                        placeholder={format === "anthropic_messages" ? "claude-3-5-haiku-latest" : "gpt-4o-mini"}
                        className="font-mono text-xs"
                      />
                    )}
                  </form.AppField>
                  <form.Field name="llm.maxTokens">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="llm-max-tokens">Max tokens</FieldLabel>
                        <Input
                          id="llm-max-tokens"
                          type="number"
                          inputMode="numeric"
                          min={1}
                          placeholder="Default"
                          className="tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                  <form.Field name="llm.temperature">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="llm-temperature">Temperature</FieldLabel>
                        <Input
                          id="llm-temperature"
                          type="number"
                          step="0.1"
                          min={0}
                          max={2}
                          placeholder="Default"
                          className="tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                </div>
              )}

              <form.Field name="llm.prompt">
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor="llm-prompt">
                      {format === "custom_json" ? "JSON request payload" : "User prompt"}
                    </FieldLabel>
                    {format === "custom_json" ? (
                      <CodeEditor
                        id="llm-prompt"
                        aria-label="JSON request payload"
                        language="json"
                        value={field.state.value}
                        onChange={field.handleChange}
                        variables={variables}
                        secrets={secretNames}
                        lineNumbers={false}
                        aria-invalid={field.state.meta.errors.length > 0}
                        className="h-40"
                      />
                    ) : (
                      <Textarea
                        id="llm-prompt"
                        rows={3}
                        placeholder="Reply with ok."
                        value={field.state.value}
                        onChange={(e) => field.handleChange(e.target.value)}
                        aria-invalid={field.state.meta.errors.length > 0}
                      />
                    )}
                    <FieldDescription>
                      {format === "custom_json"
                        ? "Raw JSON body sent to the inference endpoint. Supports {{NAME}} placeholders."
                        : "User message sent to the model. Supports {{NAME}} placeholders."}
                    </FieldDescription>
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>

              {format !== "custom_json" && (
                <form.AppField name="llm.system">
                  {(field) => (
                    <field.TextareaField
                      label="System prompt (optional)"
                      rows={2}
                      placeholder="You are a concise monitoring probe."
                      description="Optional system instructions; supports {{NAME}} placeholders."
                    />
                  )}
                </form.AppField>
              )}
            </>
          )}
        </form.Subscribe>

        <form.Subscribe
          selector={(state) =>
            [
              state.values.llm.headers.length,
              state.values.llm.mustContain.length + state.values.llm.mustNotContain.length,
              state.values.llm.jsonSchemaText.trim().length > 0 ? 1 : 0,
            ] as const
          }
        >
          {([headerCount, ruleCount, hasSchema]) => (
            <Tabs defaultValue="budgets">
              <TabsList variant="line" className="-mx-1">
                <TabsTrigger value="budgets">Latency &amp; assertions {count(ruleCount)}</TabsTrigger>
                <TabsTrigger value="schema">JSON Schema {count(hasSchema)}</TabsTrigger>
                <TabsTrigger value="headers">Headers {count(headerCount)}</TabsTrigger>
                <TabsTrigger value="tls">TLS</TabsTrigger>
              </TabsList>

              <TabsContent value="budgets" className="mt-3 flex flex-col gap-4">
                <div className="grid gap-3 @xl:grid-cols-2">
                  <form.Field name="llm.stream">
                    {(field) => (
                      <Field orientation="horizontal" className="justify-between rounded-md border px-3 py-2.5">
                        <div className="flex flex-col gap-0.5">
                          <FieldLabel htmlFor="llm-stream">SSE streaming</FieldLabel>
                          <FieldDescription>Stream chunks to measure TTFT and detect stalls.</FieldDescription>
                        </div>
                        <Switch id="llm-stream" checked={field.state.value} onCheckedChange={field.handleChange} />
                      </Field>
                    )}
                  </form.Field>
                  <form.AppField name="llm.streamStallMs">
                    {(field) => (
                      <field.NumberField
                        label="Stream stall timeout"
                        unit="ms"
                        min={500}
                        max={300_000}
                        step={500}
                        description="Max idle gap between SSE chunks before aborting as stalled."
                      />
                    )}
                  </form.AppField>
                </div>

                <div className="grid gap-3 @xl:grid-cols-3">
                  <form.Field name="llm.maxTtftMs">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="llm-max-ttft">Max TTFT (ms)</FieldLabel>
                        <Input
                          id="llm-max-ttft"
                          type="number"
                          inputMode="numeric"
                          min={1}
                          placeholder="2000"
                          className="tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                        <FieldDescription>Maximum time to first token.</FieldDescription>
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                  <form.Field name="llm.minTokensPerSec">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="llm-min-tps">Min throughput (tok/s)</FieldLabel>
                        <Input
                          id="llm-min-tps"
                          type="number"
                          step="any"
                          min={0.1}
                          placeholder="20"
                          className="tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                        <FieldDescription>Minimum generation rate.</FieldDescription>
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                  <form.Field name="llm.maxTotalMs">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="llm-max-total">Max total latency (ms)</FieldLabel>
                        <Input
                          id="llm-max-total"
                          type="number"
                          inputMode="numeric"
                          min={1}
                          placeholder="No limit"
                          className="tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                        <FieldDescription>End-to-end duration cap.</FieldDescription>
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                </div>

                <div className="grid gap-3 @xl:grid-cols-2">
                  <form.Field name="llm.mustContain">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="llm-must-contain">Must contain</FieldLabel>
                        <LineListInput
                          id="llm-must-contain"
                          values={field.state.value}
                          onChange={field.handleChange}
                          placeholder={"ok\nstatus"}
                          invalid={field.state.meta.errors.length > 0}
                        />
                        <FieldDescription>One required substring per line.</FieldDescription>
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                  <form.Field name="llm.mustNotContain">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="llm-must-not-contain">Must not contain</FieldLabel>
                        <LineListInput
                          id="llm-must-not-contain"
                          values={field.state.value}
                          onChange={field.handleChange}
                          placeholder={"error\nI cannot"}
                          invalid={field.state.meta.errors.length > 0}
                        />
                        <FieldDescription>One forbidden substring per line.</FieldDescription>
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                </div>
              </TabsContent>

              <TabsContent value="schema" className="mt-3">
                <form.Field name="llm.jsonSchemaText">
                  {(field) => (
                    <Field>
                      <FieldLabel htmlFor="llm-json-schema">JSON Schema contract (optional)</FieldLabel>
                      <CodeEditor
                        id="llm-json-schema"
                        aria-label="JSON Schema contract"
                        language="json"
                        value={field.state.value}
                        onChange={field.handleChange}
                        variables={variables}
                        secrets={secretNames}
                        lineNumbers={false}
                        aria-invalid={field.state.meta.errors.length > 0}
                        className="h-44"
                      />
                      <FieldDescription>
                        When set, the assembled assistant response must parse as JSON and satisfy this JSON Schema.
                      </FieldDescription>
                      <Errors meta={field.state.meta} />
                    </Field>
                  )}
                </form.Field>
              </TabsContent>

              <TabsContent value="headers" className="mt-3">
                <form.Field name="llm.headers">
                  {(field) => (
                    <>
                      <HeaderRows
                        label="Header"
                        headers={field.state.value}
                        onChange={field.handleChange}
                        namePlaceholder="Authorization"
                        valuePlaceholder="Bearer {{OPENAI_API_KEY}}"
                      />
                      <Errors meta={field.state.meta} />
                    </>
                  )}
                </form.Field>
              </TabsContent>

              <TabsContent value="tls" className="mt-3">
                <form.Field name="llm.tls">
                  {(field) => (
                    <div className="flex flex-col gap-2">
                      <TlsFields
                        id="llm-tls"
                        value={field.state.value}
                        onChange={field.handleChange}
                        secretNames={secretNames}
                        invalid={field.state.meta.errors.length > 0}
                      />
                      <p className="type-meta text-faint">
                        Left blank, a private location&apos;s own CA and client certificate apply.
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
