import { useState } from "react";
import type { Schemas } from "#/api/client";
import { withForm } from "#/components/app/form";
import { DevicePicker } from "#/components/app/check-form/browser-fields";
import { Errors } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

/** axe-core's standard tags, in the order the standards build on each other. */
const TAGS: { value: string; label: string }[] = [
  { value: "wcag2a", label: "WCAG 2.0 A" },
  { value: "wcag2aa", label: "WCAG 2.0 AA" },
  { value: "wcag2aaa", label: "WCAG 2.0 AAA" },
  { value: "wcag21a", label: "WCAG 2.1 A" },
  { value: "wcag21aa", label: "WCAG 2.1 AA" },
  { value: "wcag22aa", label: "WCAG 2.2 AA" },
  { value: "best-practice", label: "Best practices" },
];

const IMPACTS: { value: Schemas["Impact"]; label: string }[] = [
  { value: "critical", label: "Critical" },
  { value: "serious", label: "Serious" },
  { value: "moderate", label: "Moderate" },
  { value: "minor", label: "Minor" },
];

function numberOrUndefined(text: string): number | undefined {
  if (text.trim() === "") return undefined;
  const value = Number(text);
  return Number.isFinite(value) ? value : undefined;
}

function RuleList({ id, rules, onChange }: { id: string; rules: string[]; onChange: (rules: string[]) => void }) {
  const [text, setText] = useState(rules.join(", "));
  return (
    <Input
      id={id}
      placeholder="color-contrast, region"
      className="font-mono text-xs"
      value={text}
      onChange={(e) => setText(e.target.value)}
      onBlur={() => {
        const parsed = text
          .split(/[\s,]+/)
          .map((rule) => rule.trim())
          .filter(Boolean);
        onChange(parsed);
        setText(parsed.join(", "));
      }}
    />
  );
}

export const AccessibilityFields = withForm({
  defaultValues: defaults("", []),
  render: function AccessibilityFields({ form }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 @xl:grid-cols-[1fr_240px]">
          <form.AppField name="accessibility.url">
            {(field) => <field.TextField label="Page" placeholder="https://www.example.com/" />}
          </form.AppField>
          <form.Field name="accessibility.device">
            {(field) => (
              <Field>
                <FieldLabel>Device</FieldLabel>
                <DevicePicker value={field.state.value} onChange={field.handleChange} />
                <Errors meta={field.state.meta} />
              </Field>
            )}
          </form.Field>
        </div>

        <FieldSet>
          <FieldLegend variant="label">Viewport</FieldLegend>
          <div className="flex items-center gap-2">
            <form.Field name="accessibility.viewportWidth">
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
            <form.Field name="accessibility.viewportHeight">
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
          <form.Field name="accessibility.viewportWidth">{(field) => <Errors meta={field.state.meta} />}</form.Field>
        </FieldSet>

        <form.Field name="accessibility.tags">
          {(field) => {
            const tags = field.state.value;
            const known = new Set(TAGS.map((tag) => tag.value));
            const options = [
              ...TAGS,
              ...tags.filter((tag) => !known.has(tag)).map((tag) => ({ value: tag, label: tag })),
            ];
            return (
              <FieldSet>
                <FieldLegend variant="label">Standards</FieldLegend>
                <FieldDescription>
                  The axe-core rules to run, by the standard they belong to. With none ticked, every rule runs.
                </FieldDescription>
                <div className="grid gap-2 @md:grid-cols-2 @3xl:grid-cols-4">
                  {options.map((tag) => (
                    <FieldLabel key={tag.value} htmlFor={`tag-${tag.value}`} className="cursor-pointer">
                      <Field orientation="horizontal">
                        <Checkbox
                          id={`tag-${tag.value}`}
                          checked={tags.includes(tag.value)}
                          onCheckedChange={(checked) =>
                            field.handleChange(
                              checked ? [...tags, tag.value] : tags.filter((value) => value !== tag.value),
                            )
                          }
                        />
                        <span className="flex-1">{tag.label}</span>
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
          <FieldLegend variant="label">Most violations allowed</FieldLegend>
          <FieldDescription>
            How many rules may fail at each impact before the check fails. Blank allows any number.
          </FieldDescription>
          <div className="grid grid-cols-2 gap-2 @xl:grid-cols-4">
            {IMPACTS.map((impact) => (
              <form.Field key={impact.value} name={`accessibility.maxViolations.${impact.value}`}>
                {(field) => (
                  <Field>
                    <FieldLabel htmlFor={`limit-${impact.value}`}>{impact.label}</FieldLabel>
                    <Input
                      id={`limit-${impact.value}`}
                      type="number"
                      inputMode="numeric"
                      min={0}
                      placeholder="Any"
                      className="tabular-nums"
                      value={field.state.value ?? ""}
                      onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                    />
                  </Field>
                )}
              </form.Field>
            ))}
          </div>
        </FieldSet>

        <form.Field name="accessibility.ignoreRules">
          {(field) => (
            <Field>
              <FieldLabel htmlFor="a11y-ignore">Rules to ignore</FieldLabel>
              <RuleList id="a11y-ignore" rules={field.state.value} onChange={field.handleChange} />
              <FieldDescription>
                axe-core rule ids. Their violations are still listed on each run, but never fail it.
              </FieldDescription>
              <Errors meta={field.state.meta} />
            </Field>
          )}
        </form.Field>

        <form.Field name="accessibility.pageQuality">
          {(field) => (
            <Field orientation="horizontal" className="justify-between">
              <div className="flex flex-col gap-1">
                <FieldLabel htmlFor="a11y-quality">Audit page quality</FieldLabel>
                <FieldDescription>
                  Also run Lighthouse&apos;s SEO and best-practices audits: meta description, crawlable links, image
                  sizes, doctype and more.
                </FieldDescription>
              </div>
              <Switch id="a11y-quality" checked={field.state.value} onCheckedChange={field.handleChange} />
            </Field>
          )}
        </form.Field>
        <form.Subscribe selector={(state) => state.values.accessibility.pageQuality}>
          {(enabled) =>
            enabled && (
              <div className="flex flex-col gap-2">
                <div className="grid gap-2 @xl:grid-cols-2">
                  <form.Field name="accessibility.minSeo">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="a11y-seo">Lowest SEO score</FieldLabel>
                        <Input
                          id="a11y-seo"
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
                  <form.Field name="accessibility.minBestPractices">
                    {(field) => (
                      <Field>
                        <FieldLabel htmlFor="a11y-practices">Lowest best-practices score</FieldLabel>
                        <Input
                          id="a11y-practices"
                          type="number"
                          inputMode="numeric"
                          min={0}
                          max={100}
                          placeholder="Report only"
                          className="tabular-nums"
                          value={field.state.value ?? ""}
                          onChange={(e) => field.handleChange(numberOrUndefined(e.target.value))}
                        />
                      </Field>
                    )}
                  </form.Field>
                </div>
                <p className="type-meta text-faint">
                  A score is the share of the category&apos;s audits that applied to the page and passed, out of 100.
                </p>
              </div>
            )
          }
        </form.Subscribe>
      </FieldGroup>
    );
  },
});
