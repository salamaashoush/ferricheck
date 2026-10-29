import { Link, createFileRoute, useNavigate, useRouter } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import { keys, locationChecksQuery, locationQuery, orgQuery, secretsQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { ConfirmDialog, Modal } from "#/components/app/dialog";
import { READ_ONLY, isAdmin, plural, useLocationPatch } from "#/components/app/locations";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { TlsFields } from "#/components/app/tls-fields";
import type { TlsValues } from "#/components/app/tls-fields";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/_detail/settings")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(secretsQuery(params.org)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Location", "Settings") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: LocationSettings,
});

function General({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const router = useRouter();
  const { draft, update, dirty, commit } = useDraft({ name: location.name, region: location.region });
  const save = useLocationPatch(org, location, "Location saved");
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
  const save = useLocationPatch(org, location, "Offline alert saved");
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
  const save = useLocationPatch(org, location, "TLS defaults saved");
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
  const admin = isAdmin(organization);
  const readOnly = !admin || !location.private;
  return (
    <>
      <General org={org} location={location} readOnly={readOnly} />
      <Isolation org={org} location={location} readOnly={readOnly} />
      <OfflineAlert org={org} location={location} readOnly={readOnly} />
      <Tls org={org} location={location} readOnly={readOnly} />
      {!readOnly && <Pause org={org} location={location} />}
      {!readOnly && <Delete org={org} location={location} />}
    </>
  );
}
