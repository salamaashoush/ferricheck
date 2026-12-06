import { createFileRoute, useRouter } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import { keys, locationChecksQuery, locationQuery, orgQuery, orgVariablesQuery, projectsQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { READ_ONLY, plural, useLocationPatch } from "#/components/app/locations";
import { RadioCards } from "#/components/app/radio-cards";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { TlsFields } from "#/components/app/tls-fields";
import type { TlsValues } from "#/components/app/tls-fields";
import { WarmFloorCard } from "#/components/app/warm-floor-editor";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { managesLocations } from "#/lib/locations";

export const Route = createFileRoute("/_app/$org/locations/$locationId/_detail/settings")({
  loader: ({ context, params }) => context.queryClient.ensureInfiniteQueryData(organizationSecrets(params.org)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Settings") }] }),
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
      collapsible
      summary={[draft.name.trim() || location.name, draft.region.trim() || false]}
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

type Granted = { all: "every" | "chosen"; chosen: string[] };

function grantedOf(location: Location): Granted {
  return {
    all: location.grant.allProjects ? "every" : "chosen",
    chosen: location.grant.projects.map((project) => project.id).sort(),
  };
}

function Projects({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const projects = useQuery(projectsQuery(org)).data ?? [];
  const checks = useQuery(locationChecksQuery(org, location.id)).data ?? [];
  const { draft, update, dirty, commit } = useDraft(grantedOf(location));
  const save = useAction(
    (next: Granted) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/locations/{id}/grant", {
          params: { path: { org, id: location.id } },
          body: { allProjects: next.all === "every", projects: next.all === "every" ? [] : next.chosen },
        }),
      ),
    {
      success: (grant) =>
        grant.allProjects ? `Every project may use ${location.name}` : `${location.name} runs only the chosen projects`,
      invalidates: [[...keys.org(org), "locations"]],
      inline: true,
    },
  );
  const here = new Map<string, number>();
  for (const check of checks) here.set(check.projectId, (here.get(check.projectId) ?? 0) + 1);
  const listed = readOnly ? projects.filter((project) => draft.chosen.includes(project.id)) : projects;
  const leftOut = projects.filter((project) => !draft.chosen.includes(project.id) && (here.get(project.id) ?? 0) > 0);
  const toggle = (id: string, on: boolean) =>
    update({ chosen: on ? [...draft.chosen, id].sort() : draft.chosen.filter((chosen) => chosen !== id) });
  const projectCount = draft.chosen.length + location.grant.hiddenProjects;
  return (
    <SettingsCard
      id="projects"
      title="Projects"
      description="Whose checks, tests, suites and sessions run here. A location inside a production network can be kept to the projects that belong there; the others do not list it, and its runners never take their work."
      collapsible
      summary={
        draft.all === "every"
          ? ["Every project"]
          : [projectCount === 0 ? "No projects" : plural(projectCount, "project")]
      }
      hint={readOnly ? READ_ONLY : "Leaving out a project is refused while its checks run here."}
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () => save.mutate(draft, { onSuccess: (grant) => commit(grantedOf({ ...location, grant })) }),
      }}
      error={save.error}
      errorTitle="Projects not saved"
    >
      <RadioCards
        legend="Projects"
        hideLegend
        name={`location-${location.id}-projects`}
        value={draft.all}
        onValueChange={(all) => update({ all })}
        columns={2}
        disabled={readOnly}
        options={[
          {
            value: "every",
            title: "Every project",
            description: "Every project in the organization, and those made later.",
          },
          { value: "chosen", title: "Chosen projects", description: "Only the projects ticked below." },
        ]}
      />
      {draft.all === "chosen" && (
        <FieldSet>
          <FieldLegend variant="label">Chosen projects</FieldLegend>
          {listed.length > 0 ? (
            <div className="flex flex-col divide-y rounded-md border">
              {listed.map((project) => {
                const count = here.get(project.id) ?? 0;
                return (
                  <label
                    key={project.id}
                    htmlFor={`grant-${location.id}-${project.id}`}
                    className="flex h-11 cursor-pointer items-center gap-3 px-3"
                  >
                    <Checkbox
                      id={`grant-${location.id}-${project.id}`}
                      checked={draft.chosen.includes(project.id)}
                      disabled={readOnly}
                      onCheckedChange={(checked) => toggle(project.id, checked === true)}
                    />
                    <span className="min-w-0 flex-1 truncate">{project.name}</span>
                    {project.archivedAt && <Badge variant="outline">Archived</Badge>}
                    <span className="shrink-0 type-meta text-muted-foreground tabular-nums">
                      {count > 0 ? `${plural(count, "check")} here` : null}
                    </span>
                  </label>
                );
              })}
            </div>
          ) : (
            <p className="type-prose text-muted-foreground">No project is chosen, so nothing runs here.</p>
          )}
          <FieldDescription>
            {leftOut.length > 0
              ? `${leftOut.map((project) => project.name).join(", ")} ${leftOut.length === 1 ? "has" : "have"} checks here: move them to another location before leaving ${leftOut.length === 1 ? "it" : "them"} out.`
              : location.grant.hiddenProjects > 0
                ? `Also ${plural(location.grant.hiddenProjects, "project")} you do not reach.`
                : draft.chosen.length === 0
                  ? "With none ticked, no project may use the location until one is."
                  : `${plural(draft.chosen.length, "project")} may use it.`}
          </FieldDescription>
        </FieldSet>
      )}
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
      collapsible
      summary={[sandboxed ? "Sandboxes required" : "Process isolation"]}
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

function Concurrency({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const { draft, update, dirty, commit } = useDraft({
    capped: location.maxRunning != null,
    cap: location.maxRunning ?? 10,
  });
  const save = useLocationPatch(org, location, "Concurrency saved");
  return (
    <SettingsCard
      id="concurrency"
      title="Concurrency"
      description="The most jobs the location's runners hold at once, for targets that cannot take more. Work past it waits in the queue."
      collapsible
      summary={[draft.capped ? `${draft.cap} concurrent` : "Unlimited"]}
      hint={
        readOnly
          ? READ_ONLY
          : "Two runners asking at the same moment may pass it by one batch; it is a ceiling, not a lock."
      }
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(
            { maxRunning: draft.capped ? draft.cap : null },
            {
              onSuccess: (updated) =>
                commit({ capped: updated.maxRunning != null, cap: updated.maxRunning ?? draft.cap }),
            },
          ),
      }}
      error={save.error}
      errorTitle="Concurrency not saved"
    >
      <div className="flex flex-wrap items-end gap-4">
        <Field orientation="horizontal" className="w-auto">
          <Switch id="location-capped" checked={draft.capped} onCheckedChange={(capped) => update({ capped })} />
          <FieldLabel htmlFor="location-capped">Run at most</FieldLabel>
        </Field>
        <Field className="w-28">
          <FieldLabel htmlFor="location-cap" className="sr-only">
            Jobs at once
          </FieldLabel>
          <Input
            id="location-cap"
            type="number"
            min={1}
            max={100000}
            disabled={!draft.capped}
            value={draft.cap}
            onChange={(e) => update({ cap: Number(e.target.value) })}
          />
        </Field>
        <span className="pb-2 text-muted-foreground">jobs at once</span>
      </div>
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
      collapsible
      summary={[draft.alerting ? `After ${draft.minutes} min` : "Off"]}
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

/** The organization's own secrets: TLS defaults name them, since a location belongs to no project. */
const organizationSecrets = (org: string) => orgVariablesQuery(org, [], { kind: "secret", level: "organization" });

function tlsOf(location: Location): TlsValues {
  return {
    caBundle: location.tls.caBundle ?? "",
    clientCert: location.tls.clientCert ?? "",
    clientKey: location.tls.clientKey ?? "",
  };
}

function Tls({ org, location, readOnly }: { org: string; location: Location; readOnly: boolean }) {
  const secrets = useInfiniteQuery(organizationSecrets(org));
  const secretNames = (secrets.data?.pages ?? []).flatMap((page) => page.items).map((s) => s.name);
  const { draft, setDraft, dirty, commit } = useDraft(tlsOf(location));
  const save = useLocationPatch(org, location, "TLS defaults saved");
  const hasCa = Boolean(draft.caBundle.trim());
  const hasClient = Boolean(draft.clientCert.trim() || draft.clientKey.trim());
  return (
    <SettingsCard
      id="tls"
      title="TLS defaults"
      description="What checks here use when they set none of their own: the CA your company signs internal services with, and a client certificate for services that ask for one."
      collapsible
      summary={hasCa || hasClient ? [hasCa && "Custom CA", hasClient && "Client certificate"] : ["System defaults"]}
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

function LocationSettings() {
  const { org, locationId } = Route.useParams();
  const { data: location } = useSuspenseQuery(locationQuery(org, locationId));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = managesLocations(organization);
  const readOnly = !admin || !location.private;
  return (
    <>
      <General org={org} location={location} readOnly={readOnly} />
      <Projects org={org} location={location} readOnly={readOnly} />
      <Isolation org={org} location={location} readOnly={readOnly} />
      <Concurrency org={org} location={location} readOnly={readOnly} />
      <WarmFloorCard org={org} location={location} readOnly={readOnly} collapsible defaultOpen={false} />
      <OfflineAlert org={org} location={location} readOnly={readOnly} />
      <Tls org={org} location={location} readOnly={readOnly} />
    </>
  );
}
