import { Link } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useId, useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, statusComponentsQuery } from "#/api/queries";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";

export type ReportState = Schemas["ReportState"];
export type ComponentImpact = Schemas["ComponentImpact"];
type Component = Schemas["StatusComponent"];

/** An incident report's states, in the order a story goes. */
export const INCIDENT_STATES: { value: ReportState; label: string; hint: string }[] = [
  { value: "investigating", label: "Investigating", hint: "Something is wrong and you are finding out what." },
  { value: "identified", label: "Identified", hint: "You know the cause and are fixing it." },
  { value: "monitoring", label: "Monitoring", hint: "A fix is out and you are watching it hold." },
  { value: "resolved", label: "Resolved", hint: "It is over." },
];

const IMPACTS: { value: ComponentImpact; label: string }[] = [
  { value: "degraded", label: "Degraded" },
  { value: "partial_outage", label: "Partial outage" },
  { value: "major_outage", label: "Major outage" },
];

const UNAFFECTED = "none";

/** "Card payments and Refunds": the components a message names. */
export function componentNames(names: string[]): string {
  if (names.length <= 1) return names[0] ?? "";
  return `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
}

type Impacts = Record<string, ComponentImpact>;

/** Each component of the page with what it suffers, or not affected. */
function ImpactPicker({
  components,
  value,
  onChange,
}: {
  components: Component[];
  value: Impacts;
  onChange: (value: Impacts) => void;
}) {
  if (components.length === 0) {
    return (
      <FieldSet>
        <FieldLegend variant="label">Affected components</FieldLegend>
        <FieldDescription>The page has no components yet, so the report names none.</FieldDescription>
      </FieldSet>
    );
  }
  return (
    <FieldSet>
      <FieldLegend variant="label">Affected components</FieldLegend>
      <FieldDescription>What each shows on the page while the report is open.</FieldDescription>
      <div className="flex flex-col divide-y rounded-md border">
        {components.map((component) => (
          <div key={component.id} className="flex items-center gap-3 px-3 py-1.5">
            <span className="min-w-0 flex-1 truncate">{component.name}</span>
            <Select
              value={value[component.id] ?? UNAFFECTED}
              onValueChange={(impact) => {
                const next = { ...value };
                if (impact === UNAFFECTED) delete next[component.id];
                else next[component.id] = impact as ComponentImpact;
                onChange(next);
              }}
            >
              <SelectTrigger size="sm" className="w-40" aria-label={`Impact on ${component.name}`}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={UNAFFECTED}>Not affected</SelectItem>
                {IMPACTS.map((impact) => (
                  <SelectItem key={impact.value} value={impact.value}>
                    {impact.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        ))}
      </div>
    </FieldSet>
  );
}

function StatePicker({
  value,
  onChange,
  closing,
}: {
  value: ReportState;
  onChange: (state: ReportState) => void;
  closing: boolean;
}) {
  const states = INCIDENT_STATES.filter((state) => closing || state.value !== "resolved");
  return (
    <Field>
      <FieldLabel>State</FieldLabel>
      <Select value={value} onValueChange={(state) => onChange(state as ReportState)}>
        <SelectTrigger aria-label="State">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {states.map((state) => (
            <SelectItem key={state.value} value={state.value}>
              {state.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
      <FieldDescription>{INCIDENT_STATES.find((state) => state.value === value)?.hint}</FieldDescription>
    </Field>
  );
}

const toInput = (impacts: Impacts) => Object.entries(impacts).map(([componentId, impact]) => ({ componentId, impact }));

/**
 * Writes a status report on `page`: its title, first state and message, and
 * what each component suffers. From an incident, the report links it and the
 * components following its checks start out affected.
 */
export function NewReportDialog({
  org,
  page: fixed,
  pages = [],
  incident,
  open,
  onOpenChange,
  onCreated,
}: {
  org: string;
  /** The page it goes on; or, from an incident, one of `pages` picked in the dialog. */
  page?: { id: string; title: string };
  pages?: { id: string; title: string }[];
  incident?: { id: string; title: string; checkId?: string | null; checkIds?: string[] };
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onCreated?: (report: Schemas["StatusReportDetail"]) => void;
}) {
  const queryClient = useQueryClient();
  const [picked, setPicked] = useState(pages[0]?.id);
  const page = fixed ?? pages.find((p) => p.id === picked) ?? pages[0];
  const components = useQuery({ ...statusComponentsQuery(org, page?.id ?? ""), enabled: open && Boolean(page) });
  const checks = [incident?.checkId, ...(incident?.checkIds ?? [])].filter(Boolean) as string[];
  const followed = (components.data ?? []).filter((c) => c.checks.some((check) => checks.includes(check.id)));
  const [title, setTitle] = useState(incident?.title ?? "");
  const [state, setState] = useState<ReportState>("investigating");
  const [message, setMessage] = useState<string>();
  const [impacts, setImpacts] = useState<Impacts>();
  const [notify, setNotify] = useState(true);
  const shownImpacts = impacts ?? Object.fromEntries(followed.map((c) => [c.id, "major_outage" as ComponentImpact]));
  const named = (components.data ?? []).filter((c) => shownImpacts[c.id]).map((c) => c.name);
  const shownMessage = message ?? (named.length ? `We are investigating problems with ${componentNames(named)}.` : "");
  const reset = () => {
    setPicked(pages[0]?.id);
    setTitle(incident?.title ?? "");
    setState("investigating");
    setMessage(undefined);
    setImpacts(undefined);
    setNotify(true);
  };
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) reset();
      }}
      size="lg"
      title={fixed ? `Publish to ${fixed.title}` : "Publish to a status page"}
      description="Your users read this on the page, and subscribers hear it. Write it for them, not for the team."
      submitLabel="Publish report"
      errorTitle="Report not published"
      submitDisabled={!page || !title.trim() || !shownMessage.trim()}
      onSubmit={async () => {
        if (!page) return;
        const report = await unwrap(
          api.POST("/api/v1/orgs/{org}/status-pages/{id}/reports", {
            params: { path: { org, id: page.id } },
            body: {
              title: title.trim(),
              state,
              message: shownMessage.trim(),
              components: toInput(shownImpacts),
              incidentIds: incident ? [incident.id] : [],
              notify,
              draft: false,
            },
          }),
        );
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] }),
          queryClient.invalidateQueries({ queryKey: keys.incidents(org) }),
        ]);
        onCreated?.(report);
      }}
    >
      {!fixed && pages.length > 0 && (
        <Field>
          <FieldLabel>Status page</FieldLabel>
          <Select
            value={page?.id}
            onValueChange={(id) => {
              setPicked(id);
              setImpacts(undefined);
              setMessage(undefined);
            }}
          >
            <SelectTrigger aria-label="Status page">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {pages.map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.title}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
      <Field>
        <FieldLabel htmlFor="report-title">Title</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="report-title"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              placeholder="Card payments failing for some customers"
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <StatePicker value={state} onChange={setState} closing={false} />
      <ImpactPicker components={components.data ?? []} value={shownImpacts} onChange={setImpacts} />
      <Field>
        <FieldLabel htmlFor="report-message">Message</FieldLabel>
        <DialogField name="message">
          {(error) => (
            <Textarea
              id="report-message"
              value={shownMessage}
              onChange={(event) => setMessage(event.target.value)}
              placeholder="What your users notice, and what you are doing about it."
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <NotifyField checked={notify} onChange={setNotify} />
    </FormDialog>
  );
}

export function NotifyField({ checked, onChange }: { checked: boolean; onChange: (checked: boolean) => void }) {
  const id = useId();
  return (
    <label htmlFor={id} className="flex cursor-pointer items-start gap-3">
      <Checkbox id={id} checked={checked} onCheckedChange={(next) => onChange(next === true)} className="mt-0.5" />
      <span className="flex flex-col gap-0.5">
        <span className="font-medium">Notify subscribers</span>
        <span className="text-muted-foreground">Leave it off to correct the page quietly.</span>
      </span>
    </label>
  );
}

/** Posts an update to an open report: its new state, message and impacts. */
export function UpdateReportDialog({
  org,
  report,
  open,
  onOpenChange,
  initialState,
  initialMessage,
}: {
  org: string;
  report: Pick<Schemas["StatusReport"], "id" | "pageId" | "title" | "state" | "components">;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initialState?: ReportState;
  initialMessage?: string;
}) {
  const queryClient = useQueryClient();
  const components = useQuery({ ...statusComponentsQuery(org, report.pageId), enabled: open });
  const current = Object.fromEntries(report.components.map((c) => [c.componentId, c.impact])) as Impacts;
  const [state, setState] = useState<ReportState>(initialState ?? report.state);
  const [message, setMessage] = useState(initialMessage ?? "");
  const [impacts, setImpacts] = useState<Impacts>(current);
  const [notify, setNotify] = useState(true);
  const closing = state === "resolved";
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setState(initialState ?? report.state);
          setMessage(initialMessage ?? "");
          setImpacts(current);
          setNotify(true);
        }
      }}
      size="lg"
      title={`Update ${report.title}`}
      description="A new entry on the report; what was said before stays."
      submitLabel="Post update"
      errorTitle="Update not posted"
      submitDisabled={!message.trim()}
      onSubmit={async () => {
        await unwrap(
          api.POST("/api/v1/orgs/{org}/status-pages/{id}/reports/{report}/updates", {
            params: { path: { org, id: report.pageId, report: report.id } },
            body: { state, message: message.trim(), components: closing ? null : toInput(impacts), notify },
          }),
        );
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] }),
          queryClient.invalidateQueries({ queryKey: keys.incidents(org) }),
        ]);
      }}
    >
      <StatePicker value={state} onChange={setState} closing />
      {!closing && <ImpactPicker components={components.data ?? []} value={impacts} onChange={setImpacts} />}
      <Field>
        <FieldLabel htmlFor="update-message">Message</FieldLabel>
        <DialogField name="message">
          {(error) => (
            <Textarea
              id="update-message"
              value={message}
              onChange={(event) => setMessage(event.target.value)}
              placeholder={closing ? "Card payments work normally again." : "What changed since the last update."}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <NotifyField checked={notify} onChange={setNotify} />
    </FormDialog>
  );
}

/** A report's updates, newest first, as its readers saw them. */
export function UpdateStream({ updates }: { updates: Schemas["ReportUpdate"][] }) {
  if (updates.length === 0) return <EmptyState variant="inline" title="No updates yet." />;
  return (
    <ol aria-label="Updates" className="flex flex-col divide-y rounded-lg border bg-card">
      {updates.map((update) => (
        <li key={update.id} className="grid gap-x-6 gap-y-1 px-4 py-3 sm:grid-cols-[140px_1fr]">
          <div className="flex flex-col gap-0.5">
            <StatusBadge status={update.state} />
            <Timestamp iso={update.createdAt} className="type-meta text-faint" />
          </div>
          <div className="flex min-w-0 flex-col gap-1">
            <p className="max-w-[72ch] type-prose whitespace-pre-wrap">{update.message}</p>
            <p className="type-meta text-faint">
              {update.author ?? "ferricheck"}
              {update.impacts.length > 0 &&
                ` · ${update.impacts.map((i) => `${i.name} ${statusLabel(i.impact).toLowerCase()}`).join(", ")}`}
              {update.notify ? " · subscribers told" : ""}
              {update.editedAt ? " · edited" : ""}
            </p>
          </div>
        </li>
      ))}
    </ol>
  );
}

/** The link to a report's page in the app. */
export function ReportLink({
  org,
  page,
  report,
  children,
  className,
}: {
  org: string;
  page: string;
  report: string;
  children: React.ReactNode;
  className?: string;
}) {
  return (
    <Link
      to="/$org/status-pages/$pageId/reports/$reportId"
      params={{ org, pageId: page, reportId: report }}
      className={className}
    >
      {children}
    </Link>
  );
}
