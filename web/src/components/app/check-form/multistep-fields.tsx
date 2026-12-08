import { useStore } from "@tanstack/react-form";
import { useState } from "react";
import { cn } from "cn";
import { KeyedRows } from "#/components/app/keyed-rows";
import { ArrowDown, ArrowUp, ChevronDown, Plus, Trash2 } from "lucide-react";
import { CodeEditor } from "#/components/app/code/code-editor";
import { sectionErrorCount, withForm } from "#/components/app/form";
import { TlsFields } from "#/components/app/tls-fields";
import { AssertionRows } from "#/components/app/check-form/http-fields";
import { Errors, HeaderRows } from "#/components/app/check-form/shared";
import { BODILESS, defaults, newStep } from "#/components/app/check-form/values";
import type { StepValues } from "#/components/app/check-form/values";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { FieldDescription } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { useRowKeys } from "#/hooks/use-row-keys";
import { languageOf } from "#/components/app/code/syntax";

type Extract = StepValues["extract"][number];

const METHODS = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

type ExtractSource = { value: Extract["source"]; label: string; property?: string };

const EXTRACT_SOURCES: readonly [ExtractSource, ...ExtractSource[]] = [
  { value: "json_body", label: "JSON body", property: "$.token" },
  { value: "header", label: "Header", property: "location" },
  { value: "body", label: "Body text" },
  { value: "status_code", label: "Status code" },
];

function ExtractRows({ rows, onChange }: { rows: Extract[]; onChange: (rows: Extract[]) => void }) {
  const keys = useRowKeys(rows);
  const update = (index: number, patch: Partial<Extract>) =>
    onChange(rows.map((row, i) => (i === index ? { ...row, ...patch } : row)));
  return (
    <div className="flex flex-col gap-2">
      {rows.map((row, index) => {
        const source = EXTRACT_SOURCES.find((s) => s.value === row.source) ?? EXTRACT_SOURCES[0];
        return (
          <div key={keys[index]} className="flex flex-wrap items-center gap-2">
            <Input
              aria-label={`Value ${index + 1} name`}
              placeholder="TOKEN"
              className="w-32 font-mono text-xs"
              value={row.name}
              onChange={(e) => update(index, { name: e.target.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_") })}
            />
            <span className="text-faint">from</span>
            <Select
              value={row.source}
              onValueChange={(value) =>
                update(index, {
                  source: value as Extract["source"],
                  property: EXTRACT_SOURCES.find((s) => s.value === value)?.property ? (row.property ?? "") : null,
                })
              }
            >
              <SelectTrigger aria-label={`Value ${index + 1} source`} className="w-36">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {EXTRACT_SOURCES.map((s) => (
                  <SelectItem key={s.value} value={s.value}>
                    {s.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {source.property && (
              <Input
                aria-label={`Value ${index + 1} path`}
                placeholder={source.property}
                className="min-w-32 flex-1 font-mono text-xs"
                value={row.property ?? ""}
                onChange={(e) => update(index, { property: e.target.value })}
              />
            )}
            <label
              htmlFor={`extract-secret-${keys[index]}`}
              className="flex items-center gap-1.5 text-muted-foreground"
            >
              <Checkbox
                id={`extract-secret-${keys[index]}`}
                aria-label={`Value ${index + 1} is secret`}
                checked={row.secret !== false}
                onCheckedChange={(checked) => update(index, { secret: checked === true })}
              />
              Secret
            </label>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              aria-label={`Remove value ${index + 1}`}
              onClick={() => onChange(rows.filter((_, i) => i !== index))}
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
        onClick={() => onChange([...rows, { name: "", source: "json_body", property: "", secret: true }])}
      >
        <Plus /> Value
      </Button>
    </div>
  );
}

function StepEditor({
  step,
  index,
  count,
  variables,
  secrets,
  invalid = false,
  expandSignal,
  onChange,
  onMove,
  onRemove,
}: {
  step: StepValues;
  index: number;
  count: number;
  variables: readonly string[];
  /** The names in `variables` redacted from results: secrets and earlier steps' values. */
  secrets: readonly string[];
  invalid?: boolean;
  expandSignal?: number;
  onChange: (step: StepValues) => void;
  onMove: (to: number) => void;
  onRemove: () => void;
}) {
  const [open, setOpen] = useState(true);
  const [wasInvalid, setWasInvalid] = useState(invalid);
  const [prevSignal, setPrevSignal] = useState(expandSignal);
  if (invalid !== wasInvalid || expandSignal !== prevSignal) {
    const shouldExpand = invalid && (!wasInvalid || expandSignal !== prevSignal);
    setWasInvalid(invalid);
    setPrevSignal(expandSignal);
    if (shouldExpand) setOpen(true);
  }
  const set = (patch: Partial<StepValues>) => onChange({ ...step, ...patch });
  const contentType = step.headers.find((h) => h.name.trim().toLowerCase() === "content-type")?.value;
  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      className={cn("rounded-md border bg-card", invalid && !open && "border-bad/40")}
    >
      <div className="flex items-center gap-2 px-3 py-2">
        <span className="w-5 text-faint tabular-nums">{index + 1}</span>
        <Input
          aria-label={`Step ${index + 1} name`}
          className="h-8 max-w-56 border-transparent bg-transparent px-1.5 font-medium shadow-none focus-visible:border-input"
          value={step.name}
          onChange={(e) => set({ name: e.target.value })}
        />
        <span className="hidden min-w-0 flex-1 truncate font-mono type-meta text-muted-foreground sm:block">
          {step.method} {step.url.replace(/^https?:\/\//, "")}
        </span>
        <div className="ml-auto flex items-center">
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Move up"
            disabled={index === 0}
            onClick={() => onMove(index - 1)}
          >
            <ArrowUp />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label="Move down"
            disabled={index === count - 1}
            onClick={() => onMove(index + 1)}
          >
            <ArrowDown />
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={`Remove step ${index + 1}`}
            disabled={count === 1}
            onClick={onRemove}
          >
            <Trash2 />
          </Button>
          <CollapsibleTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={`Show step ${index + 1}`}
              className="group"
            >
              <ChevronDown className="transition-transform duration-(--duration-base) ease-(--ease-standard) group-data-[state=open]:rotate-180 motion-reduce:transition-none" />
            </Button>
          </CollapsibleTrigger>
        </div>
      </div>
      <CollapsibleContent forceMount className="flex flex-col gap-3 border-t px-3 py-3 data-[state=closed]:hidden">
        <div className="flex gap-2">
          <Select value={step.method} onValueChange={(method) => set({ method })}>
            <SelectTrigger aria-label={`Step ${index + 1} method`} className="w-28">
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
          <Input
            aria-label={`Step ${index + 1} URL`}
            placeholder="https://api.example.com/login"
            className="flex-1 font-mono text-xs"
            value={step.url}
            onChange={(e) => set({ url: e.target.value })}
          />
        </div>
        <Tabs defaultValue="assertions">
          <TabsList variant="line" className="-mx-1">
            <TabsTrigger value="assertions">Assertions</TabsTrigger>
            <TabsTrigger value="headers">Headers</TabsTrigger>
            <TabsTrigger value="body">Body</TabsTrigger>
            <TabsTrigger value="extract">Values for later steps</TabsTrigger>
          </TabsList>
          <TabsContent value="assertions" className="mt-3">
            <AssertionRows assertions={step.assertions} onChange={(assertions) => set({ assertions })} />
          </TabsContent>
          <TabsContent value="headers" className="mt-3">
            <HeaderRows label="Header" headers={step.headers} onChange={(headers) => set({ headers })} />
          </TabsContent>
          <TabsContent value="body" className="mt-3">
            {BODILESS.includes(step.method) ? (
              <p className="text-muted-foreground">{step.method} requests carry no body.</p>
            ) : (
              <CodeEditor
                aria-label={`Step ${index + 1} body`}
                language={languageOf(contentType, step.body)}
                value={step.body}
                onChange={(body) => set({ body })}
                variables={variables}
                secrets={secrets}
                lineNumbers={false}
                className="h-36"
              />
            )}
          </TabsContent>
          <TabsContent value="extract" className="mt-3 flex flex-col gap-2">
            <FieldDescription>
              Take a value from this response and use it in later steps as <code>{"{{NAME}}"}</code>, in the URL,
              headers, body or assertions. A secret value, such as a token, is redacted from results; untick it for an
              id or a name, which is shown as taken.
            </FieldDescription>
            <ExtractRows rows={step.extract} onChange={(extract) => set({ extract })} />
          </TabsContent>
        </Tabs>
      </CollapsibleContent>
    </Collapsible>
  );
}

export const MultistepFields = withForm({
  defaultValues: defaults([]),
  props: { variables: [] as readonly string[], secretNames: [] as readonly string[] },
  render: function MultistepFields({ form, variables, secretNames }) {
    const fieldMeta = useStore(form.store, (state) => state.fieldMeta);
    const submissionAttempts = useStore(form.store, (state) => state.submissionAttempts);
    return (
      <div className="flex flex-col gap-6">
        <form.Field name="multistep.steps">
          {(field) => {
            const steps = field.state.value;
            const move = (from: number, to: number) => {
              const next = [...steps];
              const [moved] = next.splice(from, 1);
              if (!moved) return;
              next.splice(to, 0, moved);
              field.handleChange(next);
            };
            return (
              <div className="flex flex-col gap-2">
                <p className="text-muted-foreground">
                  Requests run in order and the check stops at the first that fails. Use secrets, variables and earlier
                  values as <code>{"{{NAME}}"}</code>.
                </p>
                <KeyedRows rows={steps}>
                  {(step, index) => {
                    const earlier = steps.slice(0, index).flatMap((s) => s.extract);
                    const extracted = earlier.map((e) => e.name).filter(Boolean);
                    const secretExtracted = earlier
                      .filter((e) => e.secret !== false)
                      .map((e) => e.name)
                      .filter(Boolean);
                    const stepInvalid =
                      field.state.meta.errors.length > 0 ||
                      sectionErrorCount(fieldMeta, [`multistep.steps[${index}]`, `multistep.steps.${index}`]) > 0;
                    return (
                      <StepEditor
                        step={step}
                        index={index}
                        count={steps.length}
                        variables={[...variables, ...extracted]}
                        secrets={[...secretNames, ...secretExtracted]}
                        invalid={stepInvalid}
                        expandSignal={submissionAttempts}
                        onChange={(next) => field.handleChange(steps.map((s, i) => (i === index ? next : s)))}
                        onMove={(to) => move(index, to)}
                        onRemove={() => field.handleChange(steps.filter((_, i) => i !== index))}
                      />
                    );
                  }}
                </KeyedRows>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="w-fit"
                  disabled={steps.length >= 20}
                  onClick={() => field.handleChange([...steps, newStep(steps.length)])}
                >
                  <Plus /> Step
                </Button>
                <Errors meta={field.state.meta} />
              </div>
            );
          }}
        </form.Field>
        <form.Field name="multistep.tls">
          {(field) => (
            <div className="flex flex-col gap-2">
              <h3 className="type-label text-muted-foreground">Private CA and client certificate for every step</h3>
              <TlsFields
                id="multistep-tls"
                value={field.state.value}
                onChange={field.handleChange}
                secretNames={secretNames}
                invalid={field.state.meta.errors.length > 0}
              />
              <Errors meta={field.state.meta} />
            </div>
          )}
        </form.Field>
      </div>
    );
  },
});
