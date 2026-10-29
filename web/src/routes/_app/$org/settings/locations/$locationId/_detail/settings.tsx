import { Link, createFileRoute, useNavigate, useRouter } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { MoreHorizontal, Pencil, Plus, Trash2 } from "lucide-react";
import { toast } from "sonner";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, locationChecksQuery, locationQuery, orgQuery, secretsQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { DataTable, aboveRowLink } from "#/components/app/data-table";
import { ConfirmDialog, DialogField, FormDialog, Modal } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { LocationHeader, locationTitle, plural } from "#/components/app/locations";
import { TimeZonePicker } from "#/components/app/maintenance-form";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { TlsFields } from "#/components/app/tls-fields";
import type { TlsValues } from "#/components/app/tls-fields";
import { MultiSegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/settings")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(secretsQuery(params.org)),
  head: ({ matches }) => ({ meta: [{ title: locationTitle(matches, "Settings") }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: LocationSettings,
});

type Window = Schemas["MinimumWindow"];
type Schedule = Schemas["MinimumSchedule"];

const READ_ONLY = "Only owners and admins can change this.";

function usePatch(org: string, location: Location, success: string) {
  return useAction(
    (body: Schemas["LocationPatch"]) =>
      unwrap(api.PATCH("/api/v1/orgs/{org}/locations/{id}", { params: { path: { org, id: location.id } }, body })),
    { success, invalidates: [[...keys.org(org), "locations"]], inline: true },
  );
}

function General({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const router = useRouter();
  const { draft, update, dirty, commit } = useDraft({ name: location.name, region: location.region });
  const save = usePatch(org, location, "Location saved");
  return (
    <SettingsCard
      id="general"
      title="Name and region"
      description="How the location reads on every page, in the check form and in alerts."
      hint={readOnly ? READ_ONLY : "Use 60 characters at most for the name."}
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(
            { name: draft.name, region: draft.region },
            {
              onSuccess: (updated) => {
                commit({ name: updated.name, region: updated.region });
                void router.invalidate();
              },
            },
          ),
      }}
      error={save.error}
      errorTitle="Location not saved"
    >
      <div className="grid gap-5 sm:grid-cols-2">
        <Field>
          <FieldLabel htmlFor="location-name">Name</FieldLabel>
          <Input id="location-name" value={draft.name} onChange={(e) => update({ name: e.target.value })} />
        </Field>
        <Field>
          <FieldLabel htmlFor="location-region">Region</FieldLabel>
          <Input
            id="location-region"
            value={draft.region}
            placeholder="Optional"
            onChange={(e) => update({ region: e.target.value })}
          />
        </Field>
      </div>
      <Field>
        <FieldLabel htmlFor="location-id">ID</FieldLabel>
        <div className="flex items-center gap-1 sm:max-w-sm">
          <Input id="location-id" value={location.slug} readOnly className="font-mono" />
          <CopyButton value={location.slug} label="Copy ID" />
        </div>
        <FieldDescription>What the CLI, deploy files and the API call it. It never changes.</FieldDescription>
      </Field>
    </SettingsCard>
  );
}

function Isolation({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const [sandboxed, setSandboxed] = useState(location.isolation === "sandbox");
  const save = useAction(
    (next: boolean) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/locations/{id}", {
          params: { path: { org, id: location.id } },
          body: { isolation: next ? "sandbox" : "process" },
        }),
      ),
    {
      success: (updated) =>
        updated.isolation === "sandbox" ? "Customer code runs only in sandboxes here" : "Sandboxes no longer required",
      invalidates: [[...keys.org(org), "locations"]],
    },
  );
  return (
    <SettingsCard
      id="isolation"
      title="Isolation"
      description="Suites, sessions and browser checks run code your team wrote. On runners you trust they run as processes; required sandboxes give each job a fresh container with no network but its proxy."
      hint={readOnly ? READ_ONLY : undefined}
      readOnly={readOnly}
    >
      <Field orientation="horizontal" className="justify-between">
        <div className="flex flex-col gap-1">
          <FieldLabel htmlFor="location-sandbox">Run customer code only in sandboxes</FieldLabel>
          <FieldDescription>
            Runners started without a sandbox then take only HTTP, TCP, DNS, SSL and multistep checks here.
          </FieldDescription>
        </div>
        <Switch
          id="location-sandbox"
          checked={sandboxed}
          disabled={save.isPending}
          onCheckedChange={(next) => {
            setSandboxed(next);
            save.mutate(next, { onError: () => setSandboxed(!next) });
          }}
        />
      </Field>
    </SettingsCard>
  );
}

function OfflineAlert({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const { draft, update, dirty, commit } = useDraft({
    alerting: location.offlineAlertMinutes != null,
    minutes: location.offlineAlertMinutes ?? 10,
  });
  const save = usePatch(org, location, "Offline alert saved");
  return (
    <SettingsCard
      id="alert"
      title="Offline alert"
      description="Tells someone when the location stops running checks: no runner online for this long, or none ever connected once checks run here."
      hint={
        readOnly ? READ_ONLY : "Alerts go to the channels chosen under Observability, or to owners and admins by email."
      }
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(
            { offlineAlertMinutes: draft.alerting ? draft.minutes : null },
            {
              onSuccess: (updated) =>
                commit({
                  alerting: updated.offlineAlertMinutes != null,
                  minutes: updated.offlineAlertMinutes ?? draft.minutes,
                }),
            },
          ),
      }}
      error={save.error}
      errorTitle="Alert not saved"
    >
      <div className="flex flex-wrap items-end gap-4">
        <Field orientation="horizontal" className="w-auto">
          <Switch id="location-alert" checked={draft.alerting} onCheckedChange={(alerting) => update({ alerting })} />
          <FieldLabel htmlFor="location-alert">Alert when no runner is online for</FieldLabel>
        </Field>
        <Field className="w-28">
          <FieldLabel htmlFor="location-minutes" className="sr-only">
            Minutes
          </FieldLabel>
          <Input
            id="location-minutes"
            type="number"
            min={2}
            max={1440}
            disabled={!draft.alerting}
            value={draft.minutes}
            onChange={(e) => update({ minutes: Number(e.target.value) })}
          />
        </Field>
        <span className="pb-2 text-muted-foreground">minutes</span>
      </div>
    </SettingsCard>
  );
}

function tlsOf(location: Location): TlsValues {
  return {
    caBundle: location.tls.caBundle ?? "",
    clientCert: location.tls.clientCert ?? "",
    clientKey: location.tls.clientKey ?? "",
  };
}

function Tls({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const secrets = useQuery(secretsQuery(org));
  const secretNames = (secrets.data ?? []).filter((s) => !s.projectId).map((s) => s.name);
  const { draft, setDraft, dirty, commit } = useDraft(tlsOf(location));
  const save = usePatch(org, location, "TLS defaults saved");
  return (
    <SettingsCard
      id="tls"
      title="TLS defaults"
      description="What checks here use when they set none of their own: the CA your company signs internal services with, and a client certificate for services that ask for one."
      hint={
        readOnly ? READ_ONLY : "Usually secret references, so the material travels only inside the jobs that use it."
      }
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(
            {
              tls: {
                caBundle: draft.caBundle.trim() || null,
                clientCert: draft.clientCert.trim() || null,
                clientKey: draft.clientKey.trim() || null,
              },
            },
            { onSuccess: (updated) => commit(tlsOf(updated)) },
          ),
      }}
      error={save.error}
      errorTitle="TLS defaults not saved"
    >
      <TlsFields id={`location-${location.id}-tls`} value={draft} onChange={setDraft} secretNames={secretNames} />
    </SettingsCard>
  );
}

const DAYS = [
  { value: "1", label: "Mon" },
  { value: "2", label: "Tue" },
  { value: "3", label: "Wed" },
  { value: "4", label: "Thu" },
  { value: "5", label: "Fri" },
  { value: "6", label: "Sat" },
  { value: "7", label: "Sun" },
] as const;

function days(window: Window): string {
  const set = [...window.days].sort().join("");
  if (set === "1234567") return "Every day";
  if (set === "12345") return "Weekdays";
  if (set === "67") return "Weekends";
  return [...window.days]
    .sort()
    .map((day) => DAYS[day - 1]?.label)
    .join(", ");
}

const blank = (): Window => ({ days: [1, 2, 3, 4, 5], start: "08:00", end: "18:00", workers: 1 });

function WindowDialog({
  open,
  onOpenChange,
  initial,
  onSave,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initial?: Window;
  onSave: (window: Window) => Promise<unknown>;
}) {
  const [draft, setDraft] = useState<Window>(initial ?? blank());
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) setDraft(initial ?? blank());
  }
  return (
    <FormDialog
      open={open}
      onOpenChange={onOpenChange}
      title={initial ? "Edit window" : "Add a window"}
      description="An autoscaler keeps at least this many runners up during the window, whatever the queue."
      submitLabel={initial ? "Save window" : "Add window"}
      errorTitle="Window not saved"
      onSubmit={() => onSave({ ...draft, end: draft.end === "00:00" ? "24:00" : draft.end })}
    >
      <Field>
        <FieldLabel>Days</FieldLabel>
        <MultiSegmentedControl
          label="Days"
          items={DAYS.map((day) => ({ value: day.value, label: day.label }))}
          value={draft.days.map(String) as (typeof DAYS)[number]["value"][]}
          onChange={(next) => setDraft({ ...draft, days: next.map(Number) })}
        />
      </Field>
      <div className="grid gap-5 sm:grid-cols-3">
        <DialogField name="minimumSchedule.windows.0.start">
          {(error) => (
            <Field data-invalid={error ? true : undefined}>
              <FieldLabel htmlFor="window-start">From</FieldLabel>
              <Input
                id="window-start"
                type="time"
                value={draft.start}
                onChange={(e) => setDraft({ ...draft, start: e.target.value })}
              />
            </Field>
          )}
        </DialogField>
        <DialogField name="minimumSchedule.windows.0.end">
          {(error) => (
            <Field data-invalid={error ? true : undefined}>
              <FieldLabel htmlFor="window-end">To</FieldLabel>
              <Input
                id="window-end"
                type="time"
                value={draft.end === "24:00" ? "00:00" : draft.end}
                onChange={(e) => setDraft({ ...draft, end: e.target.value })}
              />
            </Field>
          )}
        </DialogField>
        <DialogField name="minimumSchedule.windows.0.workers">
          {(error) => (
            <Field data-invalid={error ? true : undefined}>
              <FieldLabel htmlFor="window-workers">Runners</FieldLabel>
              <Input
                id="window-workers"
                type="number"
                min={0}
                value={draft.workers}
                onChange={(e) => setDraft({ ...draft, workers: Math.max(0, Number(e.target.value) || 0) })}
              />
            </Field>
          )}
        </DialogField>
      </div>
      <FieldDescription>
        Read in the schedule&apos;s time zone. A window ending at 00:00 runs to midnight; split one that crosses
        midnight in two.
      </FieldDescription>
    </FormDialog>
  );
}

function WarmFloor({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const schedule = location.minimumSchedule;
  const save = usePatch(org, location, "Warm floor saved");
  const [editing, setEditing] = useState<number | "new">();
  const [removing, setRemoving] = useState<number>();
  const write = (next: Schedule) => save.mutateAsync({ minimumSchedule: next });
  const windows = schedule.windows.map((window, index) => ({ window, index }));
  return (
    <SettingsCard
      id="warm-floor"
      title="Warm floor"
      description="Runners an autoscaler keeps up whatever the queue, by time of day, so a burst of scheduled checks never meets a location scaled to nothing."
      hint={
        readOnly
          ? READ_ONLY
          : `Asks for ${plural(location.desiredMinimum, "runner")} now. The location's signal reports it as desiredMinimum.`
      }
      readOnly={readOnly}
      headerActions={
        !readOnly && (
          <Button size="sm" variant="outline" onClick={() => setEditing("new")}>
            <Plus /> Add window
          </Button>
        )
      }
      list={
        <DataTable
          bare
          label="Warm floor windows"
          rows={windows}
          rowKey={(row) => String(row.index)}
          empty={
            <EmptyState
              variant="inline"
              title="No windows."
              description="Without one an autoscaler may scale this location to nothing."
            />
          }
          columns={[
            { id: "days", header: "Days", grow: true, cell: ({ window }) => days(window) },
            {
              id: "from",
              header: "From",
              width: "w-24",
              cell: ({ window }) => <span className="tabular-nums">{window.start}</span>,
            },
            {
              id: "to",
              header: "To",
              width: "w-24",
              cell: ({ window }) => <span className="tabular-nums">{window.end}</span>,
            },
            {
              id: "workers",
              header: "Runners",
              align: "end",
              width: "w-24",
              cell: ({ window }) => window.workers,
            },
            {
              id: "actions",
              header: <span className="sr-only">Actions</span>,
              width: "w-10",
              className: aboveRowLink,
              cell: ({ window, index }) =>
                !readOnly && (
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={`Actions for ${days(window)}, ${window.start}`}
                      >
                        <MoreHorizontal />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end">
                      <DropdownMenuItem onSelect={() => setEditing(index)}>
                        <Pencil /> Edit…
                      </DropdownMenuItem>
                      <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(index)}>
                        <Trash2 /> Delete…
                      </DropdownMenuItem>
                    </DropdownMenuContent>
                  </DropdownMenu>
                ),
            },
          ]}
        />
      }
    >
      <Field className="sm:max-w-sm">
        <FieldLabel>Time zone</FieldLabel>
        <TimeZonePicker
          value={schedule.timezone}
          onChange={(timezone) =>
            void write({ ...schedule, timezone }).catch((error: unknown) => toast.error(errorMessage(error)))
          }
        />
        <FieldDescription>Windows follow its clock, daylight saving included.</FieldDescription>
      </Field>
      <WindowDialog
        open={editing !== undefined}
        onOpenChange={(open) => !open && setEditing(undefined)}
        initial={typeof editing === "number" ? schedule.windows[editing] : undefined}
        onSave={(window) =>
          write({
            ...schedule,
            windows:
              typeof editing === "number"
                ? schedule.windows.map((w, i) => (i === editing ? window : w))
                : [...schedule.windows, window],
          })
        }
      />
      <ConfirmDialog
        open={removing !== undefined}
        onOpenChange={(open) => !open && setRemoving(undefined)}
        title="Delete this window?"
        description="An autoscaler stops keeping runners up for it."
        action="Delete window"
        onConfirm={() => write({ ...schedule, windows: schedule.windows.filter((_, i) => i !== removing) })}
      />
    </SettingsCard>
  );
}

function Pause({ org, location }: { org: string; location: Location }) {
  const paused = location.status === "paused";
  const save = useAction(
    (next: boolean) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/locations/{id}", {
          params: { path: { org, id: location.id } },
          body: { paused: next },
        }),
      ),
    {
      success: (updated) => (updated.pausedAt ? `${updated.name} paused` : `${updated.name} resumed`),
      invalidates: [[...keys.org(org), "locations"]],
      inline: true,
    },
  );
  return (
    <SettingsCard
      id="pause"
      title="Pause location"
      description="For planned work on the network: scheduled checks here are skipped without alerting and work asked for here is refused, while its runners stay connected. Maintenance windows are for running but not alerting."
      hint={
        paused ? "Paused now." : `${plural(location.checks, "check")} ${location.checks === 1 ? "runs" : "run"} here.`
      }
      actions={
        paused ? (
          <Button size="sm" variant="outline" disabled={save.isPending} onClick={() => save.mutate(false)}>
            Resume location
          </Button>
        ) : (
          <ConfirmDialog
            title={`Pause ${location.name}?`}
            description={`Scheduled checks here are skipped and work waiting here is called off until you resume it. ${plural(location.checks, "check")} ${location.checks === 1 ? "runs" : "run"} here; runs elsewhere continue.`}
            action="Pause location"
            destructive={false}
            onConfirm={() => save.mutateAsync(true)}
          >
            <Button size="sm" variant="outline">
              Pause location…
            </Button>
          </ConfirmDialog>
        )
      }
    />
  );
}

function Delete({ org, location }: { org: string; location: Location }) {
  const navigate = useNavigate();
  const [open, setOpen] = useState(false);
  const blocked = location.exclusiveChecks > 0;
  const checks = useQuery({ ...locationChecksQuery(org, location.id), enabled: open && blocked });
  const remove = useAction(
    () => unwrap(api.DELETE("/api/v1/orgs/{org}/locations/{id}", { params: { path: { org, id: location.id } } })),
    {
      success: `${location.name} deleted`,
      invalidates: [[...keys.org(org), "locations"], keys.checks(org)],
      onSuccess: () => void navigate({ to: "/$org/settings/locations", params: { org } }),
      inline: true,
    },
  );
  const only = (checks.data ?? []).filter((check) => check.exclusive);
  return (
    <>
      <SettingsCard
        id="delete"
        tone="danger"
        title="Delete location"
        description="Removes it from every check and stops its runners' tokens. Run history, reports and suite runs keep its name."
        hint={
          blocked
            ? `${plural(location.exclusiveChecks, "check")} ${location.exclusiveChecks === 1 ? "runs" : "run"} only here; move ${location.exclusiveChecks === 1 ? "it" : "them"} first.`
            : undefined
        }
        actions={
          <Button size="sm" variant="destructive" onClick={() => setOpen(true)}>
            Delete location…
          </Button>
        }
      />
      {blocked ? (
        <Modal
          open={open}
          onOpenChange={setOpen}
          title={`${location.name} cannot be deleted yet`}
          description={`${plural(location.exclusiveChecks, "check")} ${location.exclusiveChecks === 1 ? "runs" : "run"} only here. Give ${location.exclusiveChecks === 1 ? "it" : "them"} another location first, or delete ${location.exclusiveChecks === 1 ? "it" : "them"}.`}
        >
          <ul className="flex flex-col divide-y rounded-md border">
            {checks.isPending ? (
              <li className="px-3 py-2.5 text-muted-foreground">Loading checks…</li>
            ) : (
              only.map((check) => (
                <li key={check.id} className="flex items-center justify-between gap-3 px-3 py-2.5">
                  <span className="truncate font-medium">{check.name}</span>
                  <Link
                    to="/$org/checks/$checkId/edit"
                    params={{ org, checkId: check.id }}
                    className="shrink-0 text-link hover:underline"
                  >
                    Edit locations
                  </Link>
                </li>
              ))
            )}
          </ul>
        </Modal>
      ) : (
        <ConfirmDialog
          open={open}
          onOpenChange={setOpen}
          title={`Delete ${location.name}?`}
          description={`It is removed from ${plural(location.checks, "check")}, its ${plural(location.runnersTotal, "runner")} stop working and work waiting here is called off. Run history and reports keep its name. This cannot be undone.`}
          action="Delete location"
          onConfirm={() => remove.mutateAsync(undefined)}
        />
      )}
    </>
  );
}

function LocationSettings() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const readOnly = !admin || !location.private;
  return (
    <>
      <LocationHeader org={org} location={location} active="Settings" admin={admin} />
      <General org={org} location={location} readOnly={readOnly} />
      <Isolation org={org} location={location} readOnly={readOnly} />
      <WarmFloor org={org} location={location} readOnly={readOnly} />
      <OfflineAlert org={org} location={location} readOnly={readOnly} />
      <Tls org={org} location={location} readOnly={readOnly} />
      {!readOnly && <Pause org={org} location={location} />}
      {!readOnly && <Delete org={org} location={location} />}
    </>
  );
}
