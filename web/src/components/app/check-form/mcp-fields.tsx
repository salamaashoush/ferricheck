import { Plus, Trash2 } from "lucide-react";
import { CodeEditor } from "#/components/app/code/code-editor";
import { AssertionRows, TOOL_CALL_SOURCES } from "#/components/app/check-form/http-fields";
import { Errors, HeaderRows, TokenListInput, numberOrUndefined } from "#/components/app/check-form/shared";
import { defaults, newToolCall } from "#/components/app/check-form/values";
import type { ToolCallValues } from "#/components/app/check-form/values";
import { withForm } from "#/components/app/form";
import { TlsFields } from "#/components/app/tls-fields";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { useRowKeys } from "#/hooks/use-row-keys";

function count(n: number) {
  return n > 0 ? <span className="tabular-nums text-faint">{n}</span> : null;
}

/** Shared repeatable editor for MCP and WebMCP tool call assertions. */
export function ToolCallRows({
  idPrefix,
  calls,
  onChange,
  variables,
  secretNames,
  addLabel = "Tool call",
}: {
  idPrefix: string;
  calls: ToolCallValues[];
  onChange: (calls: ToolCallValues[]) => void;
  variables: readonly string[];
  secretNames: readonly string[];
  addLabel?: string;
}) {
  const keys = useRowKeys(calls);
  const update = (index: number, patch: Partial<ToolCallValues>) =>
    onChange(calls.map((call, i) => (i === index ? { ...call, ...patch } : call)));

  return (
    <div className="flex flex-col gap-3">
      {calls.map((call, index) => (
        <div key={keys[index]} className="flex flex-col gap-3 rounded-md border bg-sunken/30 p-3">
          <div className="flex flex-wrap items-center gap-2">
            <Input
              aria-label={`Tool call ${index + 1} name`}
              placeholder="tool_name"
              className="min-w-44 flex-1 font-mono text-xs"
              value={call.name}
              onChange={(e) => update(index, { name: e.target.value })}
            />
            <label
              htmlFor={`${idPrefix}-call-err-${index}`}
              className="inline-flex cursor-pointer items-center gap-2 px-1 type-meta text-muted-foreground"
            >
              <Switch
                id={`${idPrefix}-call-err-${index}`}
                checked={call.expectError}
                onCheckedChange={(checked) => update(index, { expectError: checked })}
              />
              Expect error
            </label>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              onClick={() => onChange(calls.filter((_, i) => i !== index))}
              aria-label={`Remove tool call ${index + 1}`}
            >
              <Trash2 />
            </Button>
          </div>

          <Field>
            <FieldLabel htmlFor={`${idPrefix}-call-args-${index}`}>Arguments (JSON object)</FieldLabel>
            <CodeEditor
              id={`${idPrefix}-call-args-${index}`}
              aria-label={`Tool call ${index + 1} arguments`}
              language="json"
              value={call.argumentsJson}
              onChange={(argumentsJson) => update(index, { argumentsJson })}
              variables={variables}
              secrets={secretNames}
              lineNumbers={false}
              className="h-24"
            />
          </Field>

          <Field>
            <FieldLabel>Result assertions</FieldLabel>
            <AssertionRows
              assertions={call.assertions}
              onChange={(assertions) => update(index, { assertions })}
              sources={TOOL_CALL_SOURCES}
            />
          </Field>
        </div>
      ))}

      <Button
        type="button"
        variant="outline"
        size="sm"
        className="w-fit"
        onClick={() => onChange([...calls, newToolCall()])}
      >
        <Plus /> {addLabel}
      </Button>
    </div>
  );
}

export const McpFields = withForm({
  defaultValues: defaults([]),
  props: { variables: [] as readonly string[], secretNames: [] as readonly string[] },
  render: function McpFields({ form, variables, secretNames }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 @xl:grid-cols-[1fr_180px]">
          <form.AppField name="mcp.url">
            {(field) => (
              <field.TextField
                label="Endpoint URL"
                placeholder="https://mcp.example.com/mcp"
                className="font-mono text-xs"
                description="Streamable-HTTP MCP endpoint. Supports {{NAME}} variables and secrets."
              />
            )}
          </form.AppField>
          <form.Field name="mcp.maxLatencyMs">
            {(field) => (
              <Field>
                <FieldLabel htmlFor="mcp-max-latency">Max latency (ms)</FieldLabel>
                <Input
                  id="mcp-max-latency"
                  type="number"
                  inputMode="numeric"
                  min={1}
                  placeholder="No limit"
                  className="tabular-nums"
                  value={field.state.value ?? ""}
                  onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                />
                <Errors meta={field.state.meta} />
              </Field>
            )}
          </form.Field>
        </div>

        <form.Subscribe
          selector={(state) => [state.values.mcp.toolCalls.length, state.values.mcp.headers.length] as const}
        >
          {([callCount, headerCount]) => (
            <Tabs defaultValue="contract">
              <TabsList variant="line" className="-mx-1">
                <TabsTrigger value="contract">Contract &amp; discovery</TabsTrigger>
                <TabsTrigger value="calls">Tool calls {count(callCount)}</TabsTrigger>
                <TabsTrigger value="headers">Headers {count(headerCount)}</TabsTrigger>
                <TabsTrigger value="tls">TLS</TabsTrigger>
              </TabsList>

              <TabsContent value="contract" className="mt-3 flex flex-col gap-4">
                <form.Field name="mcp.oauthDiscovery">
                  {(field) => (
                    <Field orientation="horizontal" className="justify-between">
                      <div className="flex flex-col gap-0.5">
                        <FieldLabel htmlFor="mcp-oauth">OAuth protected-resource discovery</FieldLabel>
                        <FieldDescription>
                          Verify RFC 9728 <code>/.well-known/oauth-protected-resource</code> metadata on the server.
                        </FieldDescription>
                      </div>
                      <Switch id="mcp-oauth" checked={field.state.value} onCheckedChange={field.handleChange} />
                    </Field>
                  )}
                </form.Field>

                <form.Field name="mcp.expectedTools">
                  {(field) => (
                    <Field>
                      <FieldLabel htmlFor="mcp-expected-tools">Expected tools</FieldLabel>
                      <TokenListInput
                        id="mcp-expected-tools"
                        values={field.state.value}
                        onChange={field.handleChange}
                        placeholder="search_docs, list_projects"
                        invalid={field.state.meta.errors.length > 0}
                      />
                      <FieldDescription>
                        Comma-separated tool names that must be advertised by <code>tools/list</code>.
                      </FieldDescription>
                      <Errors meta={field.state.meta} />
                    </Field>
                  )}
                </form.Field>

                <form.AppField name="mcp.expectedSchemaSha256">
                  {(field) => (
                    <field.TextField
                      label="Pinned tools schema SHA-256"
                      placeholder="64-character hex digest (optional)"
                      className="font-mono text-xs"
                      description="Pin the canonical SHA-256 digest of sorted tools/list descriptors to fail on any schema drift."
                    />
                  )}
                </form.AppField>
              </TabsContent>

              <TabsContent value="calls" className="mt-3 flex flex-col gap-2">
                <p className="text-muted-foreground">
                  Ordered <code>tools/call</code> assertions executed after <code>initialize</code> and{" "}
                  <code>tools/list</code>.
                </p>
                <form.Field name="mcp.toolCalls">
                  {(field) => (
                    <>
                      <ToolCallRows
                        idPrefix="mcp"
                        calls={field.state.value}
                        onChange={field.handleChange}
                        variables={variables}
                        secretNames={secretNames}
                      />
                      <Errors meta={field.state.meta} />
                    </>
                  )}
                </form.Field>
              </TabsContent>

              <TabsContent value="headers" className="mt-3">
                <form.Field name="mcp.headers">
                  {(field) => (
                    <>
                      <HeaderRows
                        label="Header"
                        headers={field.state.value}
                        onChange={field.handleChange}
                        namePlaceholder="Authorization"
                        valuePlaceholder="Bearer {{MCP_TOKEN}}"
                      />
                      <Errors meta={field.state.meta} />
                    </>
                  )}
                </form.Field>
              </TabsContent>

              <TabsContent value="tls" className="mt-3">
                <form.Field name="mcp.tls">
                  {(field) => (
                    <div className="flex flex-col gap-2">
                      <TlsFields
                        id="mcp-tls"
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
