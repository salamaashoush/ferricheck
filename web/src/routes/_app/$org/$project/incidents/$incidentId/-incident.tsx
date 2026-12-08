import { useState } from "react";
import { useInfiniteQuery } from "@tanstack/react-query";
import {
  BellOff,
  BellRing,
  CheckIcon,
  CircleAlert,
  CircleCheck,
  Hand,
  Link2,
  Link2Off,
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
import { incidentsQuery } from "#/api/queries";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { StatusDot, statusLabel } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Checkbox } from "#/components/ui/checkbox";
import { Command, CommandEmpty, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Textarea } from "#/components/ui/textarea";
import { ACTIVE, incidentRef } from "#/lib/incidents";
import { cn } from "cn";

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
  unacknowledged: { icon: Siren, verb: () => "reopened the incident", tone: "bad" },
  paged: { icon: BellRing, verb: () => "paged" },
  page_failed: { icon: BellOff, verb: () => "could not deliver a page", tone: "bad" },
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
  attached: { icon: Link2, verb: (event) => `attached it to ${event.body}`, quiet: true },
  child_attached: { icon: Link2, verb: (event) => `attached ${event.body}`, quiet: true },
  child_detached: { icon: Link2Off, verb: (event) => `detached ${event.body}`, quiet: true },
  detached: { icon: Link2Off, verb: () => "detached it from the incident it was part of", quiet: true },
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
        <label htmlFor="resolution-fixed" className="flex cursor-pointer items-start gap-3">
          <RadioGroupItem id="resolution-fixed" value="fixed" className="mt-0.5" />
          <span className="flex flex-col gap-0.5">
            <span className="font-medium">Fixed</span>
            <span className="text-muted-foreground">Something was wrong and it is fixed now.</span>
          </span>
        </label>
        <label htmlFor="resolution-not-incident" className="flex cursor-pointer items-start gap-3">
          <RadioGroupItem id="resolution-not-incident" value="not_an_incident" className="mt-0.5" />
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
          <label htmlFor="resolution-tell" className="flex cursor-pointer items-start gap-3">
            <Checkbox
              id="resolution-tell"
              checked={tell}
              onCheckedChange={(next) => setTell(next === true)}
              className="mt-0.5"
            />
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

/**
 * Picks the open incident, in any project, this one is part of: the parent
 * pages for the outage, tells customers and is written up, so this one stops
 * paging.
 */
export function AttachDialog({
  org,
  incident,
  open,
  onOpenChange,
  onAttach,
}: {
  org: string;
  incident: Incident;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onAttach: (parentId: string) => Promise<unknown>;
}) {
  const [picked, setPicked] = useState<string | null>(null);
  const candidates = useInfiniteQuery({ ...incidentsQuery(org, null, ACTIVE), enabled: open });
  const rows = (candidates.data?.pages.flatMap((page) => page.items) ?? []).filter(
    (other) => other.id !== incident.id && !other.parentId,
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setPicked(null);
      }}
      title={`Attach ${incidentRef(incident)} to an incident`}
      description="It stops paging and is told and written up as part of the one it joins. It still resolves on its own."
      submitLabel="Attach"
      errorTitle="Not attached"
      submitDisabled={!picked}
      onSubmit={() => (picked ? onAttach(picked) : undefined)}
    >
      <DialogField name="parentId">
        {() => (
          <Command className="rounded-md border">
            <CommandInput placeholder="Search open incidents" aria-label="Search open incidents" />
            <CommandList className="max-h-64">
              <CommandEmpty>{candidates.isPending ? "Loading…" : "No other open incident."}</CommandEmpty>
              {rows.map((other) => (
                <CommandItem
                  key={other.id}
                  value={`${incidentRef(other)} ${other.title} ${other.projectSlug}`}
                  onSelect={() => setPicked(other.id)}
                  aria-selected={picked === other.id}
                >
                  <CheckIcon className={cn(picked === other.id ? "opacity-100" : "opacity-0")} />
                  <StatusDot status={other.status} />
                  <span className="font-medium tabular-nums">{incidentRef(other)}</span>
                  <span className="min-w-0 flex-1 truncate">{other.title}</span>
                  <span className="text-muted-foreground">{other.projectSlug}</span>
                </CommandItem>
              ))}
            </CommandList>
          </Command>
        )}
      </DialogField>
    </FormDialog>
  );
}
