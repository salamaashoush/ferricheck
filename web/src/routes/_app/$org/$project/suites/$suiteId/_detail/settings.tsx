import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { channelsQuery, keys, suiteQuery } from "#/api/queries";
import type { Suite } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { useAction } from "#/hooks/use-action";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/_detail/settings")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Settings") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: SettingsTab,
});

const READ_ONLY = "Only project admins change a suite's settings.";

function useSuitePatch(org: string, suite: Suite, success: string) {
  return useAction(
    (body: Schemas["SuiteUpdate"]) =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/suites/{id}", {
          params: { path: { org, project: suite.projectSlug, id: suite.id } },
          body,
        }),
      ),
    { success, invalidates: [keys.suites(org)], inline: true },
  );
}

function SettingsTab() {
  const { org, project, suiteId } = Route.useParams();
  const { data: suite } = useSuspenseQuery(suiteQuery(org, project, suiteId));
  const readOnly = !suite.can.includes("project.edit");
  return (
    <div className="flex flex-col gap-6">
      <Name org={org} suite={suite} readOnly={readOnly} />
      <DefaultBranch org={org} suite={suite} readOnly={readOnly} />
      <Notifications org={org} suite={suite} readOnly={readOnly} />
    </div>
  );
}

function Name({ org, suite, readOnly }: { org: string; suite: Suite; readOnly: boolean }) {
  const { draft, setDraft, dirty, commit } = useDraft(suite.name);
  const save = useSuitePatch(org, suite, "Name saved");
  return (
    <SettingsCard
      id="name"
      title="Suite name"
      description="How the suite appears in lists, alerts and pull request comments. Its source stays as CI reports it."
      hint={readOnly ? READ_ONLY : "Use 100 characters at most."}
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () => save.mutate({ name: draft }, { onSuccess: (updated) => commit(updated.name) }),
      }}
      error={save.error}
      errorTitle="Name not saved"
    >
      <Field className="max-w-sm">
        <FieldLabel htmlFor="suite-name">Name</FieldLabel>
        <Input
          id="suite-name"
          value={draft}
          maxLength={100}
          readOnly={readOnly}
          onChange={(event) => setDraft(event.target.value)}
        />
      </Field>
    </SettingsCard>
  );
}

function DefaultBranch({ org, suite, readOnly }: { org: string; suite: Suite; readOnly: boolean }) {
  const { draft, setDraft, dirty, commit } = useDraft(suite.defaultBranch ?? "");
  const save = useSuitePatch(org, suite, "Default branch saved");
  return (
    <SettingsCard
      id="default-branch"
      title="Default branch"
      description="Where the suite's health, flaky tests and the baseline every run is compared with are read."
      hint={
        readOnly ? READ_ONLY : "Empty reads every branch. CI's own default branch is taken when the suite has none."
      }
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate({ defaultBranch: draft.trim() }, { onSuccess: (updated) => commit(updated.defaultBranch ?? "") }),
      }}
      error={save.error}
      errorTitle="Default branch not saved"
    >
      <Field className="max-w-sm">
        <FieldLabel htmlFor="suite-branch">Branch</FieldLabel>
        <Input
          id="suite-branch"
          value={draft}
          placeholder="main"
          className="font-mono"
          autoComplete="off"
          spellCheck={false}
          readOnly={readOnly}
          onChange={(event) => setDraft(event.target.value)}
        />
      </Field>
    </SettingsCard>
  );
}

type Notify = { channelIds: string[]; everyBranch: boolean };

function Notifications({ org, suite, readOnly }: { org: string; suite: Suite; readOnly: boolean }) {
  const saved: Notify = {
    channelIds: suite.notify.channels.map((channel) => channel.id).sort(),
    everyBranch: suite.notify.everyBranch,
  };
  const { draft, setDraft, dirty, commit } = useDraft(saved);
  const channels = useQuery({ ...channelsQuery(org), enabled: !readOnly });
  const save = useSuitePatch(org, suite, "Notifications saved");
  const known = readOnly ? suite.notify.channels : (channels.data ?? []);
  const branch = suite.defaultBranch ?? "a branch";
  return (
    <SettingsCard
      id="notifications"
      title="Notifications"
      description={`The alert channels told when a run on ${branch} fails after passing, and when it passes again.`}
      hint={
        readOnly ? (
          READ_ONLY
        ) : (
          <>
            Channels are the organization's, made in{" "}
            <Link to="/$org/alerts/channels" params={{ org }} className="text-link hover:underline">
              Alerts
            </Link>
            .
          </>
        )
      }
      readOnly={readOnly}
      save={{
        dirty,
        pending: save.isPending,
        onSave: () =>
          save.mutate(
            { notify: draft },
            {
              onSuccess: (updated) =>
                commit({
                  channelIds: updated.notify.channels.map((channel) => channel.id).sort(),
                  everyBranch: updated.notify.everyBranch,
                }),
            },
          ),
      }}
      error={save.error}
      errorTitle="Notifications not saved"
    >
      <div className="flex max-w-[42rem] flex-col gap-5">
        <FieldSet>
          <FieldLegend variant="label">Channels</FieldLegend>
          {known.length === 0 ? (
            <FieldDescription>
              {readOnly ? "The suite tells no channel." : "The organization has no alert channels yet."}
            </FieldDescription>
          ) : (
            known.map((channel) => {
              const checked = draft.channelIds.includes(channel.id);
              return (
                <Field key={channel.id} orientation="horizontal">
                  <Checkbox
                    id={`suite-channel-${channel.id}`}
                    checked={checked}
                    disabled={readOnly}
                    onCheckedChange={(next) =>
                      setDraft({
                        ...draft,
                        channelIds: (next
                          ? [...draft.channelIds, channel.id]
                          : draft.channelIds.filter((id) => id !== channel.id)
                        ).sort(),
                      })
                    }
                  />
                  <FieldLabel htmlFor={`suite-channel-${channel.id}`} className="font-normal">
                    {channel.name}
                  </FieldLabel>
                </Field>
              );
            })
          )}
        </FieldSet>
        <Field orientation="horizontal">
          <div className="flex flex-1 flex-col gap-1.5">
            <FieldLabel htmlFor="suite-every-branch">Every branch</FieldLabel>
            <FieldDescription>Each branch against its own last verdict, not only {branch}.</FieldDescription>
          </div>
          <Switch
            id="suite-every-branch"
            checked={draft.everyBranch}
            disabled={readOnly}
            onCheckedChange={(everyBranch) => setDraft({ ...draft, everyBranch })}
          />
        </Field>
      </div>
    </SettingsCard>
  );
}
