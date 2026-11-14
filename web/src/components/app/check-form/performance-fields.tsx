import { KeyedRows } from "#/components/app/keyed-rows";
import { Plus, Trash2 } from "lucide-react";
import type { Schemas } from "#/api/client";
import { withForm } from "#/components/app/form";
import { Errors } from "#/components/app/check-form/shared";
import { defaults } from "#/components/app/check-form/values";
import type { Budget } from "#/components/app/check-form/values";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

const METRICS: { value: Budget["metric"]; label: string; unit: string }[] = [
  { value: "lcp", label: "Largest Contentful Paint", unit: "ms" },
  { value: "fcp", label: "First Contentful Paint", unit: "ms" },
  { value: "cls", label: "Cumulative Layout Shift", unit: "" },
  { value: "ttfb", label: "Time to first byte", unit: "ms" },
  { value: "load", label: "Load event", unit: "ms" },
  { value: "requests", label: "Requests", unit: "" },
  { value: "transfer_bytes", label: "Transfer size", unit: "bytes" },
];

export const PerformanceFields = withForm({
  defaultValues: defaults([]),
  render: function PerformanceFields({ form }) {
    return (
      <FieldGroup>
        <div className="grid gap-2 @xl:grid-cols-[1fr_160px]">
          <form.AppField name="performance.url">
            {(field) => (
              <field.TextField
                label="Page"
                placeholder="https://www.example.com/"
                description="Variables work, as {{BASE_URL}}/pricing; secrets do not, since the trace keeps the URL."
              />
            )}
          </form.AppField>
          <form.Field name="performance.device">
            {(field) => (
              <Field>
                <FieldLabel>Device</FieldLabel>
                <Select value={field.state.value} onValueChange={(v) => field.handleChange(v as Schemas["Device"])}>
                  <SelectTrigger aria-label="Device">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="desktop">Desktop</SelectItem>
                    <SelectItem value="mobile">Mobile</SelectItem>
                  </SelectContent>
                </Select>
              </Field>
            )}
          </form.Field>
        </div>
        <form.Field name="performance.budgets" mode="array">
          {(budgets) => (
            <FieldSet>
              <FieldLegend variant="label">Budgets</FieldLegend>
              <FieldDescription>
                The check fails when a metric goes over its budget. Google rates LCP up to 2500 ms and CLS up to 0.1 as
                good.
              </FieldDescription>
              <KeyedRows rows={budgets.state.value}>
                {(budget, index) => (
                  <div className="flex gap-2">
                    <form.Field name={`performance.budgets[${index}].metric`}>
                      {(field) => (
                        <Select
                          value={field.state.value}
                          onValueChange={(v) => field.handleChange(v as Budget["metric"])}
                        >
                          <SelectTrigger aria-label={`Budget ${index + 1} metric`} className="w-64">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {METRICS.map((metric) => (
                              <SelectItem key={metric.value} value={metric.value}>
                                {metric.label}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      )}
                    </form.Field>
                    <form.Field name={`performance.budgets[${index}].max`}>
                      {(field) => (
                        <Input
                          aria-label={`Budget ${index + 1} maximum`}
                          type="number"
                          step="any"
                          className="w-36"
                          value={field.state.value}
                          onChange={(e) => field.handleChange(Number(e.target.value))}
                        />
                      )}
                    </form.Field>
                    <span className="self-center text-muted-foreground">
                      {METRICS.find((m) => m.value === budget.metric)?.unit}
                    </span>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      onClick={() => budgets.removeValue(index)}
                      aria-label="Remove budget"
                    >
                      <Trash2 />
                    </Button>
                  </div>
                )}
              </KeyedRows>
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="w-fit"
                onClick={() => budgets.pushValue({ metric: "fcp", max: 1800 })}
              >
                <Plus /> Budget
              </Button>
              <Errors meta={budgets.state.meta} />
            </FieldSet>
          )}
        </form.Field>
      </FieldGroup>
    );
  },
});
