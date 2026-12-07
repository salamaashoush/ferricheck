import { Plus, Trash2 } from "lucide-react";
import { CodeEditor } from "#/components/app/code/code-editor";
import { ToolCallRows } from "#/components/app/check-form/mcp-fields";
import { Errors } from "#/components/app/check-form/shared";
import { defaults, newExpectedWebmcpTool } from "#/components/app/check-form/values";
import type { ExpectedWebmcpToolValues, TriState } from "#/components/app/check-form/values";
import { withForm } from "#/components/app/form";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { useRowKeys } from "#/hooks/use-row-keys";

function count(n: number) {
  return n > 0 ? <span className="tabular-nums text-faint">{n}</span> : null;
}

function ExpectedToolRows({
  tools,
  onChange,
}: {
  tools: ExpectedWebmcpToolValues[];
  onChange: (tools: ExpectedWebmcpToolValues[]) => void;
}) {
  const keys = useRowKeys(tools);
  const update = (index: number, patch: Partial<ExpectedWebmcpToolValues>) =>
    onChange(tools.map((tool, i) => (i === index ? { ...tool, ...patch } : tool)));

  return (
    <div className="flex flex-col gap-3">
      {tools.map((tool, index) => (
        <div key={keys[index]} className="flex flex-col gap-2.5 rounded-md border bg-sunken/30 p-3">
          <div className="flex flex-wrap items-center gap-2">
            <Input
              aria-label={`Expected tool ${index + 1} name`}
              placeholder="search_catalog"
              className="min-w-44 flex-1 font-mono text-xs"
              value={tool.name}
              onChange={(e) => update(index, { name: e.target.value })}
            />
            <Select
              value={tool.requiredReadOnly}
              onValueChange={(value) => update(index, { requiredReadOnly: value as TriState })}
            >
              <SelectTrigger aria-label={`Expected tool ${index + 1} readOnly`} className="w-40">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="any">readOnly: any</SelectItem>
                <SelectItem value="true">readOnly: true</SelectItem>
                <SelectItem value="false">readOnly: false</SelectItem>
              </SelectContent>
            </Select>
            <Select
              value={tool.requiredConsequential}
              onValueChange={(value) => update(index, { requiredConsequential: value as TriState })}
            >
              <SelectTrigger aria-label={`Expected tool ${index + 1} consequential`} className="w-44">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="any">consequential: any</SelectItem>
                <SelectItem value="true">consequential: true</SelectItem>
                <SelectItem value="false">consequential: false</SelectItem>
              </SelectContent>
            </Select>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              onClick={() => onChange(tools.filter((_, i) => i !== index))}
              aria-label={`Remove expected tool ${index + 1}`}
            >
              <Trash2 />
            </Button>
          </div>
          <Input
            aria-label={`Expected tool ${index + 1} inputSchema SHA-256`}
            placeholder="Optional pinned inputSchema SHA-256 (64 hex chars)"
            className="font-mono text-xs"
            value={tool.expectedInputSchemaSha256}
            onChange={(e) => update(index, { expectedInputSchemaSha256: e.target.value })}
          />
        </div>
      ))}

      <Button
        type="button"
        variant="outline"
        size="sm"
        className="w-fit"
        onClick={() => onChange([...tools, newExpectedWebmcpTool()])}
      >
        <Plus /> Expected tool
      </Button>
    </div>
  );
}

export const WebmcpFields = withForm({
  defaultValues: defaults([]),
  props: { variables: [] as readonly string[], secretNames: [] as readonly string[] },
  render: function WebmcpFields({ form, variables, secretNames }) {
    return (
      <FieldGroup>
        <form.AppField name="webmcp.url">
          {(field) => (
            <field.TextField
              label="Page URL"
              placeholder="https://app.example.com/"
              description="Loaded in Chromium with WebMCP enabled. Supports {{NAME}} variables and secrets."
            />
          )}
        </form.AppField>

        <div className="grid gap-3 @xl:grid-cols-2">
          <form.Field name="webmcp.allFrames">
            {(field) => (
              <Field orientation="horizontal" className="justify-between rounded-md border px-3 py-2.5">
                <div className="flex flex-col gap-0.5">
                  <FieldLabel htmlFor="webmcp-all-frames">Discover across all frames</FieldLabel>
                  <FieldDescription>Inspect embedded iframes in addition to the top document.</FieldDescription>
                </div>
                <Switch id="webmcp-all-frames" checked={field.state.value} onCheckedChange={field.handleChange} />
              </Field>
            )}
          </form.Field>
          <form.Field name="webmcp.forbidUnlistedTools">
            {(field) => (
              <Field orientation="horizontal" className="justify-between rounded-md border px-3 py-2.5">
                <div className="flex flex-col gap-0.5">
                  <FieldLabel htmlFor="webmcp-forbid-unlisted">Forbid unlisted tools</FieldLabel>
                  <FieldDescription>Fail when the page advertises tools not listed below.</FieldDescription>
                </div>
                <Switch id="webmcp-forbid-unlisted" checked={field.state.value} onCheckedChange={field.handleChange} />
              </Field>
            )}
          </form.Field>
        </div>

        <form.Subscribe
          selector={(state) =>
            [state.values.webmcp.expectedTools.length, state.values.webmcp.toolCalls.length] as const
          }
        >
          {([expectedCount, callCount]) => (
            <Tabs defaultValue="expected">
              <TabsList variant="line" className="-mx-1">
                <TabsTrigger value="expected">Expected tools {count(expectedCount)}</TabsTrigger>
                <TabsTrigger value="calls">Read-only tool calls {count(callCount)}</TabsTrigger>
                <TabsTrigger value="setup">Setup script (optional)</TabsTrigger>
              </TabsList>

              <TabsContent value="expected" className="mt-3 flex flex-col gap-2">
                <p className="text-muted-foreground">
                  Tools expected on the page, with optional <code>readOnly</code>/<code>consequential</code> annotation
                  invariants and pinned input schema digests.
                </p>
                <form.Field name="webmcp.expectedTools">
                  {(field) => (
                    <>
                      <ExpectedToolRows tools={field.state.value} onChange={field.handleChange} />
                      <Errors meta={field.state.meta} />
                    </>
                  )}
                </form.Field>
              </TabsContent>

              <TabsContent value="calls" className="mt-3 flex flex-col gap-2">
                <p className="text-muted-foreground">
                  Optional read-only WebMCP tool calls to execute and assert on after discovery.
                </p>
                <form.Field name="webmcp.toolCalls">
                  {(field) => (
                    <>
                      <ToolCallRows
                        idPrefix="webmcp"
                        calls={field.state.value}
                        onChange={field.handleChange}
                        variables={variables}
                        secretNames={secretNames}
                        addLabel="Read-only call"
                      />
                      <Errors meta={field.state.meta} />
                    </>
                  )}
                </form.Field>
              </TabsContent>

              <TabsContent value="setup" className="mt-3">
                <form.Field name="webmcp.setupScript">
                  {(field) => (
                    <Field>
                      <FieldLabel htmlFor="webmcp-setup-script" className="sr-only">
                        Setup script
                      </FieldLabel>
                      <CodeEditor
                        id="webmcp-setup-script"
                        aria-label="Setup script"
                        language="javascript"
                        value={field.state.value}
                        onChange={field.handleChange}
                        variables={variables}
                        secrets={secretNames}
                        aria-invalid={field.state.meta.errors.length > 0}
                        className="h-44"
                      />
                      <FieldDescription>
                        Optional async JS snippet run after navigation before discovering tools (<code>page</code>,{" "}
                        <code>context</code>, and <code>browser</code> are in scope).
                      </FieldDescription>
                      <Errors meta={field.state.meta} />
                    </Field>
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
