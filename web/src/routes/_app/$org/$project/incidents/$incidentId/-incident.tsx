import { useState } from "react";
import {
  BellRing,
  CircleAlert,
  CircleCheck,
  Hand,
  MapPin,
  MapPinCheck,
  Megaphone,
  MessageSquare,
  NotebookPen,
  Pencil,
  Siren,
  UserRound,
} from "lucide-react";
import type { Schemas } from "#/api/client";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { statusLabel } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Textarea } from "#/components/ui/textarea";
import { incidentRef } from "#/lib/incidents";

export type Incident = Schemas["IncidentDetail"];
type Event = Schemas["IncidentEvent"];
export type Resolution = Schemas["Resolution"];

/**
 * What each kind of event says on the timeline; some carry their detail in
 * the verb. A new kind is one entry here.
 */
export const EVENTS: Record<
  string,
  { icon: typeof CircleAlert; verb: (event: Event) => string; tone?: Tone; quiet?: boolean }
> = {
  opened: { icon: CircleAlert, verb: () => "opened the incident", tone: "bad" },
  location_failing: { icon: MapPin, verb: () => "saw another location start failing", tone: "bad" },
  location_recovered: { icon: MapPinCheck, verb: () => "saw a location recover", tone: "ok" },
  escalated: { icon: Siren, verb: () => "escalated", tone: "bad" },
  reminded: { icon: BellRing, verb: () => "sent a reminder" },
  acknowledged: { icon: Hand, verb: () => "acknowledged", tone: "warn" },
  assigned: {
    icon: UserRound,
    verb: (event) => (event.body ? `assigned ${event.body}` : "unassigned the incident"),
    quiet: true,
  },
  severity: {
    icon: CircleAlert,
    verb: (event) => `set the severity to ${statusLabel(event.body).toLowerCase()}`,
    quiet: true,
  },
  renamed: { icon: Pencil, verb: (event) => `renamed the incident to ${event.body}`, quiet: true },
  comment: { icon: MessageSquare, verb: () => "commented" },
  status_update: { icon: Megaphone, verb: (event) => `posted a status update on ${event.body}`, quiet: true },
  postmortem: {
    icon: NotebookPen,
    verb: (event) =>
      event.body === "published"
        ? "published the public postmortem"
        : `marked the postmortem ${statusLabel(event.body).toLowerCase()}`,
    quiet: true,
  },
  resolved: { icon: CircleCheck, verb: () => "resolved", tone: "ok" },
};

/** The published reports that still tell readers the incident is going on. */
export const openReports = (incident: Incident) =>
  incident.reports.filter((report) => !report.draft && report.state !== "resolved" && report.state !== "completed");

const RESOLVED_MESSAGE = "This incident has been resolved and everything works normally again.";

export function ResolveDialog({
  incident,
  open,
  onOpenChange,
  onResolve,
}: {
  incident: Incident;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** `report` is what the open status reports say on resolving, or null to leave them open. */
  onResolve: (resolution: Resolution, note: string, report: string | null) => Promise<unknown>;
}) {
  const reports = incident.can.includes("publish") ? openReports(incident) : [];
  const pages = reports.map((report) => report.pageTitle).join(" and ");
  const [note, setNote] = useState("");
  const [resolution, setResolution] = useState<Resolution>("fixed");
  const [tell, setTell] = useState(true);
  const [message, setMessage] = useState(RESOLVED_MESSAGE);
  const reset = () => {
    setNote("");
    setResolution("fixed");
    setTell(true);
    setMessage(RESOLVED_MESSAGE);
  };
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) reset();
      }}
      title="Resolve this incident?"
      description="Everyone who was alerted hears it is over. If the check is still failing, its next failure opens a new incident."
      submitLabel="Resolve incident"
      errorTitle="Incident not resolved"
      submitDisabled={reports.length > 0 && tell && !message.trim()}
      onSubmit={() => onResolve(resolution, note.trim(), reports.length > 0 && tell ? message.trim() : null)}
    >
      <RadioGroup
        aria-label="How it ended"
        value={resolution}
        onValueChange={(value) => setResolution(value as Resolution)}
      >
        <label className="flex cursor-pointer items-start gap-3">
          <RadioGroupItem value="fixed" className="mt-0.5" />
          <span className="flex flex-col gap-0.5">
            <span className="font-medium">Fixed</span>
            <span className="text-muted-foreground">Something was wrong and it is fixed now.</span>
          </span>
        </label>
        <label className="flex cursor-pointer items-start gap-3">
          <RadioGroupItem value="not_an_incident" className="mt-0.5" />
          <span className="flex flex-col gap-0.5">
            <span className="font-medium">Not an incident</span>
            <span className="text-muted-foreground">A false alarm, left out of incident counts and times.</span>
          </span>
        </label>
      </RadioGroup>
      <Field>
        <FieldLabel htmlFor="resolution">{resolution === "fixed" ? "What fixed it" : "Why it was not one"}</FieldLabel>
        <DialogField name="note" description="Optional. It goes on the timeline.">
          {(error) => (
            <Textarea
              id="resolution"
              value={note}
              onChange={(event) => setNote(event.target.value)}
              placeholder={
                resolution === "fixed" ? "Rolled back the 14:02 deploy." : "The check's test account had expired."
              }
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      {reports.length > 0 && (
        <>
          <label className="flex cursor-pointer items-start gap-3">
            <Checkbox checked={tell} onCheckedChange={(next) => setTell(next === true)} className="mt-0.5" />
            <span className="flex flex-col gap-0.5">
              <span className="font-medium">Resolve the report on {pages}</span>
              <span className="text-muted-foreground">Readers and subscribers hear it is over.</span>
            </span>
          </label>
          {tell && (
            <Field>
              <FieldLabel htmlFor="resolution-public">What readers see</FieldLabel>
              <Textarea id="resolution-public" value={message} onChange={(event) => setMessage(event.target.value)} />
            </Field>
          )}
        </>
      )}
    </FormDialog>
  );
}

export function RenameDialog({
  incident,
  open,
  onOpenChange,
  onRename,
}: {
  incident: Incident;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onRename: (title: string) => Promise<unknown>;
}) {
  const [title, setTitle] = useState(incident.title);
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setTitle(incident.title);
      }}
      size="sm"
      title={`Rename ${incidentRef(incident)}`}
      submitLabel="Rename"
      errorTitle="Not renamed"
      submitDisabled={!title.trim() || title.trim() === incident.title}
      onSubmit={() => onRename(title.trim())}
    >
      <Field>
        <FieldLabel htmlFor="incident-title">Title</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="incident-title"
              value={title}
              onChange={(event) => setTitle(event.target.value)}
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}
