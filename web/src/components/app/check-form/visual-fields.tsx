import { withForm } from "#/components/app/form";
import { Errors } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldGroup,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Textarea } from "#/components/ui/textarea";

function numberOrUndefined(text: string): number | undefined {
  return text.trim() === "" ? undefined : Number(text);
}

const POLICIES = [
  {
    value: "alert",
    title: "Fail the run",
    description: "A screenshot that differs from its baseline fails the run, which opens an incident like any failure.",
  },
  {
    value: "record",
    title: "Record it for review",
    description: "The run passes; the change waits in the check's visual review until someone approves or rejects it.",
  },
] as const;

/**
 * How a browser check's `toHaveScreenshot` calls are judged: what a change
 * does to the run, regions painted over, and the thresholds every
 * screenshot gets unless its call sets its own.
 */
export const VisualFields = withForm({
  defaultValues: defaults("", []),
  render: function VisualFields({ form }) {
    return (
      <FieldGroup>
        <form.Field name="browser.visual.policy">
          {(field) => (
            <FieldSet>
              <FieldLegend variant="label">When a screenshot changes</FieldLegend>
              <RadioGroup value={field.state.value} onValueChange={(value) => field.handleChange(value as "alert")}>
                {POLICIES.map((policy) => (
                  <Field key={policy.value} orientation="horizontal">
                    <RadioGroupItem value={policy.value} id={`visual-policy-${policy.value}`} />
                    <FieldContent>
                      <FieldLabel htmlFor={`visual-policy-${policy.value}`} className="font-normal">
                        {policy.title}
                      </FieldLabel>
                      <FieldDescription>{policy.description}</FieldDescription>
                    </FieldContent>
                  </Field>
                ))}
              </RadioGroup>
              <Errors meta={field.state.meta} />
            </FieldSet>
          )}
        </form.Field>
        <form.Field name="browser.visual.mask">
          {(field) => (
            <Field>
              <FieldLabel htmlFor="visual-mask">Masked regions</FieldLabel>
              <Textarea
                id="visual-mask"
                rows={3}
                className="font-mono"
                placeholder={"[data-testid=clock]\n.ad-banner"}
                value={field.state.value}
                onChange={(event) => field.handleChange(event.target.value)}
              />
              <FieldDescription>
                One selector per line, painted over before every screenshot: clocks, ads, avatars, anything that changes
                from run to run.
              </FieldDescription>
              <Errors meta={field.state.meta} />
            </Field>
          )}
        </form.Field>
        <div className="grid gap-4 @xl:grid-cols-3">
          <form.Field name="browser.visual.maxDiffPercent">
            {(field) => (
              <Field>
                <FieldLabel htmlFor="visual-ratio">
                  Allowed difference <span className="text-faint">%</span>
                </FieldLabel>
                <Input
                  id="visual-ratio"
                  type="number"
                  inputMode="decimal"
                  min={0}
                  max={100}
                  step={0.01}
                  placeholder="0"
                  className="tabular-nums"
                  value={field.state.value ?? ""}
                  onChange={(event) => field.handleChange(numberOrUndefined(event.target.value))}
                />
                <FieldDescription>Share of pixels that may differ.</FieldDescription>
                <Errors meta={field.state.meta} />
              </Field>
            )}
          </form.Field>
          <form.Field name="browser.visual.maxDiffPixels">
            {(field) => (
              <Field>
                <FieldLabel htmlFor="visual-pixels">
                  Allowed pixels <span className="text-faint">px</span>
                </FieldLabel>
                <Input
                  id="visual-pixels"
                  type="number"
                  inputMode="numeric"
                  min={0}
                  step={1}
                  placeholder="0"
                  className="tabular-nums"
                  value={field.state.value ?? ""}
                  onChange={(event) => field.handleChange(numberOrUndefined(event.target.value))}
                />
                <FieldDescription>Pixels that may differ.</FieldDescription>
                <Errors meta={field.state.meta} />
              </Field>
            )}
          </form.Field>
          <form.Field name="browser.visual.threshold">
            {(field) => (
              <Field>
                <FieldLabel htmlFor="visual-threshold">Colour tolerance</FieldLabel>
                <Input
                  id="visual-threshold"
                  type="number"
                  inputMode="decimal"
                  min={0}
                  max={1}
                  step={0.05}
                  placeholder="0.2"
                  className="tabular-nums"
                  value={field.state.value ?? ""}
                  onChange={(event) => field.handleChange(numberOrUndefined(event.target.value))}
                />
                <FieldDescription>0 to 1. Anti-aliased edges never count.</FieldDescription>
                <Errors meta={field.state.meta} />
              </Field>
            )}
          </form.Field>
        </div>
      </FieldGroup>
    );
  },
});
