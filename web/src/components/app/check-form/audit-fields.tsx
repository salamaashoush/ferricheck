import type { Schemas } from "#/api/client";
import { DevicePicker } from "#/components/app/check-form/browser-fields";
import { Errors, HeaderRows, TokenListInput, numberOrUndefined } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import type { AuditCategory } from "#/components/app/check-form/values";
import { OptionGroup, withForm } from "#/components/app/form";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";

const CATEGORIES: { value: AuditCategory; label: string }[] = [
  { value: "performance", label: "Performance" },
  { value: "accessibility", label: "Accessibility" },
  { value: "best_practices", label: "Best practices" },
  { value: "seo", label: "SEO" },
  { value: "security", label: "Security" },
];

const SCORE_BUDGETS = [
  { key: "performance", label: "Performance" },
  { key: "accessibility", label: "Accessibility" },
  { key: "bestPractices", label: "Best practices" },
  { key: "seo", label: "SEO" },
  { key: "security", label: "Security" },
] as const;

const VITAL_BUDGETS = [
  { key: "lcpMs", label: "Max LCP", placeholder: "2500", unit: "ms", step: "any" },
  { key: "fcpMs", label: "Max FCP", placeholder: "1800", unit: "ms", step: "any" },
  { key: "cls", label: "Max CLS", placeholder: "0.1", unit: "", step: "0.01" },
  { key: "tbtMs", label: "Max TBT", placeholder: "200", unit: "ms", step: "any" },
] as const;

export const AuditFields = withForm({
  defaultValues: defaults([]),
  render: function AuditFields({ form }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 @xl:grid-cols-[1fr_160px]">
          <form.AppField name="audit.url">
            {(field) => (
              <field.TextField
                label="Page"
                placeholder="https://www.example.com/"
                description="Variables and secrets work as {{NAME}}."
              />
            )}
          </form.AppField>
          <form.Field name="audit.preset">
            {(field) => (
              <Field>
                <FieldLabel>Preset</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Schemas["Device"])}>
                  <SelectTrigger aria-label="Preset">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="mobile">Mobile</SelectItem>
                    <SelectItem value="desktop">Desktop</SelectItem>
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
        </div>

        <form.Field name="audit.categories">
          {(field) => {
            const selected = field.state.value;
            return (
              <FieldSet>
                <FieldLegend variant="label">Categories</FieldLegend>
                <FieldDescription>Categories to evaluate. Leave all unticked to run every category.</FieldDescription>
                <div className="grid gap-2 @md:grid-cols-3 @3xl:grid-cols-5">
                  {CATEGORIES.map((category) => (
                    <FieldLabel key={category.value} htmlFor={`audit-cat-${category.value}`} className="cursor-pointer">
                      <Field orientation="horizontal">
                        <Checkbox
                          id={`audit-cat-${category.value}`}
                          checked={selected.includes(category.value)}
                          onCheckedChange={(checked) =>
                            field.handleChange(
                              checked
                                ? [...selected, category.value]
                                : selected.filter((value) => value !== category.value),
                            )
                          }
                        />
                        <span className="flex-1">{category.label}</span>
                      </Field>
                    </FieldLabel>
                  ))}
                </div>
                <Errors meta={field.state.meta} />
              </FieldSet>
            );
          }}
        </form.Field>

        <FieldSet>
          <FieldLegend variant="label">Minimum category scores</FieldLegend>
          <FieldDescription>
            Each score runs from 0 to 100. Blank reports the score without failing the check.
          </FieldDescription>
          <div className="grid grid-cols-2 gap-2 @xl:grid-cols-5">
            {SCORE_BUDGETS.map((budget) => (
              <form.Field key={budget.key} name={`audit.budgets.${budget.key}`}>
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor={`audit-score-${budget.key}`}>{budget.label}</FieldLabel>
                    <Input
                      id={`audit-score-${budget.key}`}
                      type="number"
                      inputMode="numeric"
                      min={0}
                      max={100}
                      placeholder="Report only"
                      className="tabular-nums"
                      value={field.state.value ?? ""}
                      onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                    />
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>
            ))}
          </div>
        </FieldSet>

        <FieldSet>
          <FieldLegend variant="label">Web Vitals budgets</FieldLegend>
          <FieldDescription>
            Fail when a Core Web Vital exceeds its budget. Leave blank to record without failing.
          </FieldDescription>
          <div className="grid grid-cols-2 gap-2 @xl:grid-cols-4">
            {VITAL_BUDGETS.map((vital) => (
              <form.Field key={vital.key} name={`audit.budgets.${vital.key}`}>
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor={`audit-vital-${vital.key}`}>
                      {vital.label}
                      {vital.unit ? ` (${vital.unit})` : ""}
                    </FieldLabel>
                    <Input
                      id={`audit-vital-${vital.key}`}
                      type="number"
                      step={vital.step}
                      min={0}
                      placeholder={vital.placeholder}
                      className="tabular-nums"
                      value={field.state.value ?? ""}
                      onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                    />
                    <Errors meta={field.state.meta} />
                  </Field>
                )}
              </form.Field>
            ))}
          </div>
        </FieldSet>

        <FieldSet>
          <FieldLegend variant="label">Accessibility &amp; security guardrails</FieldLegend>
          <div className="grid gap-3 @xl:grid-cols-[160px_160px_1fr]">
            <form.Field name="audit.budgets.maxCriticalA11y">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="audit-max-critical">Max critical a11y</FieldLabel>
                  <Input
                    id="audit-max-critical"
                    type="number"
                    inputMode="numeric"
                    min={0}
                    placeholder="Any"
                    className="tabular-nums"
                    value={field.state.value ?? ""}
                    onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                  />
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
            <form.Field name="audit.budgets.maxSeriousA11y">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="audit-max-serious">Max serious a11y</FieldLabel>
                  <Input
                    id="audit-max-serious"
                    type="number"
                    inputMode="numeric"
                    min={0}
                    placeholder="Any"
                    className="tabular-nums"
                    value={field.state.value ?? ""}
                    onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                  />
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
            <form.Field name="audit.budgets.requireSecurityHeaders">
              {(field) => (
                <Field>
                  <FieldLabel htmlFor="audit-sec-headers">Required security headers</FieldLabel>
                  <TokenListInput
                    id="audit-sec-headers"
                    values={field.state.value}
                    onChange={field.handleChange}
                    placeholder="csp-xss, has-hsts, strict-transport-security"
                    invalid={field.state.meta.errors.length > 0}
                  />
                  <FieldDescription>
                    Comma-separated Lighthouse audit IDs or HTTP header names that must pass.
                  </FieldDescription>
                  <Errors meta={field.state.meta} />
                </Field>
              )}
            </form.Field>
          </div>
        </FieldSet>

        <form.Subscribe
          selector={(state) => ({
            includeCoverage: state.values.audit.includeCoverage,
            includeSelectorStats: state.values.audit.includeSelectorStats,
            device: state.values.audit.device,
            viewportWidth: state.values.audit.viewportWidth,
            viewportHeight: state.values.audit.viewportHeight,
            headerCount: state.values.audit.extraHeaders.length,
          })}
        >
          {(opt) => {
            const summary = [
              opt.includeCoverage && "Coverage",
              opt.includeSelectorStats && "Selector stats",
              opt.device,
              opt.viewportWidth && opt.viewportHeight && `${opt.viewportWidth}×${opt.viewportHeight}`,
              opt.headerCount > 0 && `${opt.headerCount} extra ${opt.headerCount === 1 ? "header" : "headers"}`,
            ]
              .filter(Boolean)
              .join(" · ");
            return (
              <OptionGroup title="Diagnostics, browser &amp; headers" summary={summary || "Preset defaults"}>
                <div className="grid gap-4 @xl:grid-cols-2">
                  <form.Field name="audit.includeCoverage">
                    {(field) => (
                      <Field orientation="horizontal" className="justify-between">
                        <div className="flex flex-col gap-0.5">
                          <FieldLabel htmlFor="audit-coverage">JS &amp; CSS coverage</FieldLabel>
                          <FieldDescription>Collect unused code insights via V8/Blink coverage.</FieldDescription>
                        </div>
                        <Switch id="audit-coverage" checked={field.state.value} onCheckedChange={field.handleChange} />
                      </Field>
                    )}
                  </form.Field>
                  <form.Field name="audit.includeSelectorStats">
                    {(field) => (
                      <Field orientation="horizontal" className="justify-between">
                        <div className="flex flex-col gap-0.5">
                          <FieldLabel htmlFor="audit-selectors">CSS selector stats</FieldLabel>
                          <FieldDescription>Collect Blink selector matching stats.</FieldDescription>
                        </div>
                        <Switch id="audit-selectors" checked={field.state.value} onCheckedChange={field.handleChange} />
                      </Field>
                    )}
                  </form.Field>
                </div>

                <div className="grid gap-3 @xl:grid-cols-[240px_1fr]">
                  <form.Field name="audit.device">
                    {(field) => (
                      <Field>
                        <FieldLabel>Device override</FieldLabel>
                        <DevicePicker value={field.state.value} onChange={field.handleChange} />
                        <Errors meta={field.state.meta} />
                      </Field>
                    )}
                  </form.Field>
                  <FieldSet>
                    <FieldLegend variant="label">Viewport override</FieldLegend>
                    <div className="flex items-center gap-2">
                      <form.Field name="audit.viewportWidth">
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
                      <form.Field name="audit.viewportHeight">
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
                      <span className="type-meta text-faint">pixels</span>
                    </div>
                    <form.Field name="audit.viewportWidth">{(field) => <Errors meta={field.state.meta} />}</form.Field>
                  </FieldSet>
                </div>

                <form.Field name="audit.extraHeaders">
                  {(field) => (
                    <Field>
                      <FieldLabel>Extra HTTP headers</FieldLabel>
                      <HeaderRows label="Header" headers={field.state.value} onChange={field.handleChange} />
                      <Errors meta={field.state.meta} />
                    </Field>
                  )}
                </form.Field>
              </OptionGroup>
            );
          }}
        </form.Subscribe>
      </FieldGroup>
    );
  },
});
