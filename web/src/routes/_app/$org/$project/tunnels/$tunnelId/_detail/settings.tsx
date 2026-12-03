import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectsQuery, tunnelQuery } from "#/api/queries";
import type { Tunnel } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { READ_ONLY, allowlistOf, managesTunnels } from "#/components/app/tunnels";
import { useAction } from "#/hooks/use-action";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_app/$org/$project/tunnels/$tunnelId/_detail/settings")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Settings") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: SettingsTab,
});

function useTunnelPatch(org: string, tunnel: Tunnel, success: string) {
  return useAction(
    (body: Schemas["TunnelPatch"]) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/tunnels/{id}", {
          params: { path: { org, project: tunnel.projectSlug, id: tunnel.id } },
          body,
        }),
      ),
    { success, invalidates: [keys.tunnels(org)], inline: true },
  );
}

function SettingsTab() {
  const { org, project, tunnelId } = Route.useParams();
  const { data: tunnel } = useSuspenseQuery(tunnelQuery(org, project, tunnelId));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const readOnly = !managesTunnels(projects.find((p) => p.id === tunnel.projectId)) || Boolean(tunnel.closedAt);
  return (
    <div className="flex flex-col gap-6">
      <Allowlist org={org} tunnel={tunnel} readOnly={readOnly} />
      <OfflineAlert org={org} tunnel={tunnel} readOnly={readOnly} />
      <Description org={org} tunnel={tunnel} readOnly={readOnly} />
    </div>
  );
}

function Allowlist({ org, tunnel, readOnly }: { org: string; tunnel: Tunnel; readOnly: boolean }) {
  const { draft, setDraft, dirty, commit } = useDraft(tunnel.allowlist.join("\n"));
  const save = useTunnelPatch(org, tunnel, "Allowlist saved");
  const rulesCount = allowlistOf(draft).length;
  return (
    <SettingsCard
      id="allowlist"
      title="Allowed hosts and ports"
      description="What jobs may reach through the tunnel; anything else is refused before it leaves ferricheck. Connected agents learn a change at once."
      collapsible
      summary={[rulesCount === 0 ? "No rules" : `${rulesCount} ${rulesCount === 1 ? "rule" : "rules"}`]}
      hint={readOnly ? READ_ONLY : "Saved entries show as ferricheck reads them. An empty allowlist reaches nothing."}
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(
            { allowlist: allowlistOf(draft) },
            { onSuccess: (updated) => commit(updated.allowlist.join("\n")) },
          ),
        label: "Save allowlist",
      }}
      error={save.error}
      errorTitle="Allowlist not saved"
    >
      <Field>
        <FieldLabel htmlFor={`allowlist-${tunnel.id}`}>Entries</FieldLabel>
        <Textarea
          id={`allowlist-${tunnel.id}`}
          rows={Math.max(4, tunnel.allowlist.length + 1)}
          spellCheck={false}
          readOnly={readOnly}
          className="font-mono type-meta"
          placeholder={"localhost:3000\n*.corp.example.com:443,8000-8100\n10.0.0.0/8:*\n[fd00::/8]:443"}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <FieldDescription>
          One host:ports entry per line: a name, a domain and its subdomains as *.example.com, an address or a network,
          then ports, port ranges or * for any. An agent started with --allow reaches only what both lists admit.
        </FieldDescription>
      </Field>
    </SettingsCard>
  );
}

function OfflineAlert({ org, tunnel, readOnly }: { org: string; tunnel: Tunnel; readOnly: boolean }) {
  const { draft, update, dirty, commit } = useDraft({
    alerting: tunnel.offlineAlertMinutes != null,
    minutes: tunnel.offlineAlertMinutes ?? 5,
  });
  const save = useTunnelPatch(org, tunnel, "Offline alert saved");
  return (
    <SettingsCard
      id="alert"
      title="Offline alert"
      description="Tells someone when checks through the tunnel stop being judged: no agent connected for this long, or none ever once checks use it. A tunnel no check uses never alerts."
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
          <Switch
            id="tunnel-alert"
            checked={draft.alerting}
            disabled={readOnly}
            onCheckedChange={(alerting) => update({ alerting })}
          />
          <FieldLabel htmlFor="tunnel-alert">Alert when no agent is connected for</FieldLabel>
        </Field>
        <Field className="w-28">
          <FieldLabel htmlFor="tunnel-minutes" className="sr-only">
            Minutes
          </FieldLabel>
          <Input
            id="tunnel-minutes"
            type="number"
            min={1}
            max={1440}
            disabled={!draft.alerting || readOnly}
            value={draft.minutes}
            onChange={(e) => update({ minutes: Number(e.target.value) })}
          />
        </Field>
        <span className="pb-2 text-muted-foreground">minutes</span>
      </div>
    </SettingsCard>
  );
}

function Description({ org, tunnel, readOnly }: { org: string; tunnel: Tunnel; readOnly: boolean }) {
  const { draft, setDraft, dirty, commit } = useDraft(tunnel.description);
  const save = useTunnelPatch(org, tunnel, "Description saved");
  return (
    <SettingsCard
      id="description"
      title="Description"
      description="Shown under the tunnel's name: which network it reaches and who runs its agents."
      collapsible
      summary={[draft.trim() ? "Set" : "None"]}
      hint={readOnly ? READ_ONLY : undefined}
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () => save.mutate({ description: draft }, { onSuccess: (updated) => commit(updated.description) }),
      }}
      error={save.error}
      errorTitle="Description not saved"
    >
      <Field>
        <FieldLabel htmlFor="tunnel-description">Description</FieldLabel>
        <Textarea
          id="tunnel-description"
          rows={2}
          readOnly={readOnly}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          placeholder="The office network; agents on gw-1 and gw-2, run by the platform team."
        />
      </Field>
    </SettingsCard>
  );
}
