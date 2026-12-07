import { CodeEditor } from "#/components/app/code/code-editor";
import { DevicePicker } from "#/components/app/check-form/browser-fields";
import { Errors, TokenListInput, numberOrUndefined } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import { OptionGroup, withForm } from "#/components/app/form";
import { size } from "#/components/app/run/common";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";

export const HeapFields = withForm({
  defaultValues: defaults([]),
  props: { variables: [] as readonly string[], secretNames: [] as readonly string[] },
  render: function HeapFields({ form, variables, secretNames }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 @xl:grid-cols-[1fr_160px]">
          <form.AppField name="heap.url">
            {(field) => (
              <field.TextField
                label="Page"
                placeholder="https://app.example.com/"
                description="Loaded before the optional setup script and baseline V8 heap snapshot."
              />
            )}
          </form.AppField>
          <form.AppField name="heap.iterations">
            {(field) => <field.NumberField label="Iterations" min={1} max={50} description="Action loops (1–50)." />}
          </form.AppField>
        </div>

        <Tabs defaultValue="action">
          <TabsList variant="line" className="-mx-1">
            <TabsTrigger value="action">Action script</TabsTrigger>
            <TabsTrigger value="setup">Setup script (optional)</TabsTrigger>
          </TabsList>
          <TabsContent value="action" className="mt-3">
            <form.Field name="heap.actionScript">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="heap-action-script" className="sr-only">
                    Action script
                  </FieldLabel>
                  <CodeEditor
                    id="heap-action-script"
                    aria-label="Action script"
                    language="javascript"
                    value={field.state.value}
                    onChange={field.handleChange}
                    variables={variables}
                    secrets={secretNames}
                    aria-invalid={field.state.meta.errors.length > 0}
                    className="h-44"
                  />
                  <FieldDescription>
                    Async JavaScript repeated between baseline and final snapshots. <code>page</code>,{" "}
                    <code>context</code>, <code>browser</code>, and <code>iteration</code> are in scope.
                  </FieldDescription>
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
          </TabsContent>
          <TabsContent value="setup" className="mt-3">
            <form.Field name="heap.setupScript">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="heap-setup-script" className="sr-only">
                    Setup script
                  </FieldLabel>
                  <CodeEditor
                    id="heap-setup-script"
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
                    Optional one-time async snippet run before the baseline snapshot (e.g. sign in or warm caches).{" "}
                    <code>page</code>, <code>context</code>, and <code>browser</code> are in scope.
                  </FieldDescription>
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
          </TabsContent>
        </Tabs>

        <FieldSet>
          <FieldLegend variant="label">Leak budgets</FieldLegend>
          <FieldDescription>
            Thresholds evaluated against the V8 heap diff between baseline and final snapshots. Leave blank to report
            only.
          </FieldDescription>
          <div className="grid gap-3 @xl:grid-cols-3">
            <form.Field name="heap.budgets.maxRetainedGrowthBytes">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="heap-max-growth">Max retained growth (bytes)</FieldLabel>
                  <Input
                    id="heap-max-growth"
                    type="number"
                    inputMode="numeric"
                    min={0}
                    placeholder="5242880"
                    className="tabular-nums"
                    value={field.state.value ?? ""}
                    onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                  />
                  <FieldDescription>
                    {field.state.value != null
                      ? `Fails above ${size(field.state.value)} net heap growth.`
                      : "Net final − baseline bytes."}
                  </FieldDescription>
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
            <form.Field name="heap.budgets.maxDetachedDomNodes">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="heap-max-detached">Max detached DOM nodes</FieldLabel>
                  <Input
                    id="heap-max-detached"
                    type="number"
                    inputMode="numeric"
                    min={0}
                    placeholder="0"
                    className="tabular-nums"
                    value={field.state.value ?? ""}
                    onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                  />
                  <FieldDescription>Detached DOM nodes in the final snapshot.</FieldDescription>
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
            <form.Field name="heap.budgets.maxDuplicateStringBytes">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="heap-max-dup-strings">Max duplicate strings (bytes)</FieldLabel>
                  <Input
                    id="heap-max-dup-strings"
                    type="number"
                    inputMode="numeric"
                    min={0}
                    placeholder="1048576"
                    className="tabular-nums"
                    value={field.state.value ?? ""}
                    onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                  />
                  <FieldDescription>
                    {field.state.value != null
                      ? `Fails above ${size(field.state.value)} duplicated strings.`
                      : "Total bytes held by duplicate strings."}
                  </FieldDescription>
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
          </div>
        </FieldSet>

        <form.Field name="heap.budgets.forbiddenGrowingClasses">
          {(field) => (
            <Field>
              <FieldLabel htmlFor="heap-forbidden-classes">Forbidden growing classes</FieldLabel>
              <TokenListInput
                id="heap-forbidden-classes"
                values={field.state.value}
                onChange={field.handleChange}
                placeholder="Detached HTMLElement, EventListener, Closure"
                invalid={field.state.meta.errors.length > 0}
              />
              <FieldDescription>
                Comma-separated V8 class names that must not show net positive growth across iterations.
              </FieldDescription>
              <Errors meta={field.state.meta} />
            </Field>
          )}
        </form.Field>

        <form.Subscribe
          selector={(state) => ({
            device: state.values.heap.device,
            viewportWidth: state.values.heap.viewportWidth,
            viewportHeight: state.values.heap.viewportHeight,
          })}
        >
          {(opt) => {
            const summary = [
              opt.device,
              opt.viewportWidth && opt.viewportHeight && `${opt.viewportWidth}×${opt.viewportHeight}`,
            ]
              .filter(Boolean)
              .join(" · ");
            return (
              <OptionGroup title="Browser viewport &amp; device" summary={summary || "Default desktop viewport"}>
                <div className="grid gap-3 @xl:grid-cols-[240px_1fr]">
                  <form.Field name="heap.device">
                    {(field) => (
                      <Field>
                        <FieldLabel>Device</FieldLabel>
                        <DevicePicker value={field.state.value} onChange={field.handleChange} />
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                  <FieldSet>
                    <FieldLegend variant="label">Viewport</FieldLegend>
                    <div className="flex items-center gap-2">
                      <form.Field name="heap.viewportWidth">
                        {(field) => (
                          <Input
                            aria-label="Viewport width"
                            type="number"
                            inputMode="numeric"
                            placeholder="1280"
                            className="w-28 tabular-nums"
                            value={field.state.value ?? ""}
                            onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                          />
                        )}
                      </form.Field>
                      <span className="text-faint">×</span>
                      <form.Field name="heap.viewportHeight">
                        {(field) => (
                          <Input
                            aria-label="Viewport height"
                            type="number"
                            inputMode="numeric"
                            placeholder="720"
                            className="w-28 tabular-nums"
                            value={field.state.value ?? ""}
                            onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                          />
                        )}
                      </form.Field>
                      <span className="type-meta text-faint">pixels; overrides the device</span>
                    </div>
                    <form.Field name="heap.viewportWidth">{(field) => <Errors meta={field.state.meta} />}</form.Field>
                  </FieldSet>
                </div>
              </OptionGroup>
            );
          }}
        </form.Subscribe>
      </FieldGroup>
    );
  },
});
