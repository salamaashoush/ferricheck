import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Fragment, useState } from "react";
import { z } from "zod";
import { ApiError, api, unwrap } from "#/api/client";
import { CircleDot } from "lucide-react";
import {
  browserSessionQuery,
  environmentsQuery,
  keys,
  projectLocationsQuery,
  projectVariablesQuery,
} from "#/api/queries";
import type { Schemas } from "#/api/client";
import { CheckForm, defaults } from "#/components/app/check-form";
import { KindPicker } from "#/components/app/check-form/kind-picker";
import { SecretChoices } from "#/components/app/recorder/secret-choices";
import { choiceMissing, defaultChoice, renamed } from "#/components/app/recorder/secrets";
import type { SecretChoice } from "#/components/app/recorder/secrets";
import { may } from "#/lib/browser-sessions";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, kindLabel } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Button } from "#/components/ui/button";

const KINDS = [
  "http",
  "multistep",
  "heartbeat",
  "browser",
  "performance",
  "accessibility",
  "audit",
  "heap",
  "mcp",
  "llm",
  "webmcp",
  "tcp",
  "dns",
  "ssl",
] as const satisfies readonly CheckKind[];

export const Route = createFileRoute("/_app/$org/$project/checks/new")({
  validateSearch: z.object({
    kind: z.enum(KINDS).optional(),
    recording: z.string().optional(),
  }),
  loaderDeps: ({ search }) => ({ recording: search.recording }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
      deps.recording
        ? context.queryClient.ensureQueryData(browserSessionQuery(params.org, params.project, deps.recording))
        : null,
    ]),
  staticData: { crumb: "New check" },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewCheck,
});

const SLOW = new Set<CheckKind>(["browser", "performance", "accessibility", "audit", "heap", "webmcp"]);

function NewCheck() {
  const { org, project } = Route.useParams();
  const { recording: recordingId, kind: chosen } = Route.useSearch();
  const recording = useQuery({
    ...browserSessionQuery(org, project, recordingId ?? ""),
    enabled: Boolean(recordingId),
  }).data;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const kind: CheckKind | undefined = recordingId ? "browser" : chosen;
  const kept = recording?.recording?.secrets ?? [];
  const environments = useQuery({ ...environmentsQuery(org, project), enabled: kept.length > 0 }).data ?? [];
  const projectSecrets = (useQuery({ ...projectVariablesQuery(org, project), enabled: kept.length > 0 }).data ?? [])
    .filter((row) => row.kind === "secret" && row.level !== "environment")
    .map((row) => row.name);
  const maySave = recording ? may(recording, "save_secrets") : false;
  const [chosenSecrets, setChosenSecrets] = useState<Record<string, SecretChoice>>({});
  const secretChoices = Object.fromEntries(
    kept.map((secret) => [
      secret.name,
      chosenSecrets[secret.name] ?? defaultChoice(secret.name, projectSecrets, maySave),
    ]),
  );

  if (!kind) {
    return (
      <Page>
        <PageHeader title="New check" description="Choose what to check. Every field after this depends on it." />
        <KindPicker org={org} project={project} />
      </Page>
    );
  }

  // Default to locations that have a runner, so a first check runs at once.
  const online = locations.filter((l) => l.status === "online").map((l) => l.id);
  const initial = defaults(recording ? [recording.locationId] : online.slice(0, 1));
  initial.kind = kind;
  if (SLOW.has(kind)) {
    initial.intervalSeconds = 600;
    initial.timeoutMs = 60_000;
  }
  if (recording?.recording?.spec) {
    initial.browser.script = recording.recording.spec;
    initial.browser.style = recording.recording.style;
    initial.name = `Journey on ${recording.url ? new URL(recording.url).host : "the site"}`;
    initial.browser.browsers = [recording.browser];
    initial.browser.context.device = recording.device ?? "";
    initial.browser.context.viewportWidth = recording.viewport?.width;
    initial.browser.context.viewportHeight = recording.viewport?.height;
    initial.browser.context.colorScheme = recording.colorScheme ?? "";
    initial.browser.context.locale = recording.locale ?? "";
    initial.browser.context.timezone = recording.timezone ?? "";
    initial.browser.context.latitude = recording.geolocation?.latitude;
    initial.browser.context.longitude = recording.geolocation?.longitude;
    initial.browser.context.extraHeaders = recording.extraHeaders ?? [];
    if (recording.tunnel && !recording.tunnel.ephemeral) {
      initial.tunnelId = recording.tunnel.id;
    }
  }
  return (
    <Page>
      <PageHeader
        title="New check"
        meta={[
          <Fragment key="kind">
            <KindIcon kind={kind} className="text-muted-foreground" />
            {kindLabel(kind)}
          </Fragment>,
          !recordingId && (
            <Link
              key="change-kind"
              to="/$org/$project/checks/new"
              params={{ org, project }}
              className="text-link hover:underline"
            >
              Change kind
            </Link>
          ),
        ]}
      />
      <CheckForm
        key={kind}
        org={org}
        project={project}
        onCancel={() => void navigate({ to: "/$org/$project/checks", params: { org, project } })}
        initial={initial}
        submitLabel="Create check"
        recordAction={
          <Button type="button" variant="outline" size="sm" asChild>
            <Link to="/$org/$project/sessions" params={{ org, project }} search={{ create: true, preset: "recording" }}>
              <CircleDot /> Record
            </Link>
          </Button>
        }
        recordedSecrets={
          recording && kept.length > 0 ? (
            <SecretChoices
              secrets={kept}
              choices={secretChoices}
              onChange={(name, choice) => setChosenSecrets((current) => ({ ...current, [name]: choice }))}
              maySave={maySave}
              projectSecrets={projectSecrets}
              environments={environments}
            />
          ) : undefined
        }
        onSubmit={async (submitted) => {
          const input =
            recording && kept.length > 0
              ? await readSecrets(org, project, recording.id, secretChoices, submitted)
              : submitted;
          await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "variables"] });
          const check = await unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/checks", {
              params: { path: { org, project } },
              body: input,
            }),
          );
          await queryClient.invalidateQueries({ queryKey: keys.checks(org) });
          await navigate({ to: "/$org/$project/checks/$checkId", params: { org, project, checkId: check.id } });
        }}
      />
    </Page>
  );
}

/**
 * Carries out where a check made from a recording reads each secret the
 * recording kept: the recorded value saved as a project secret, a value
 * typed here saved as one, or another secret read in its place; the
 * recording lets go of each as it is used. Answers the check's input with
 * its script reading the names chosen.
 */
async function readSecrets(
  org: string,
  project: string,
  session: string,
  choices: Record<string, SecretChoice>,
  input: Schemas["CheckInput"],
): Promise<Schemas["CheckInput"]> {
  const missing = Object.entries(choices)
    .map(([name, choice]) => choiceMissing(name, choice))
    .filter(Boolean);
  if (missing.length > 0) throw new Error(missing.join(" "));
  let script = input.kind === "browser" ? input.config.script : "";
  // A retry after the check itself failed finds the recording's copies
  // already used; what was done holds.
  const once = (request: Promise<unknown>) =>
    request.catch((cause: unknown) => {
      if (!(cause instanceof ApiError && cause.status === 404)) throw cause;
    });
  for (const [name, choice] of Object.entries(choices)) {
    const path = { org, project, id: session, name };
    if (choice.how === "existing") script = renamed(script, name, choice.name);
    if (choice.how === "save") {
      await once(
        unwrap(
          api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/secrets/{name}/save", {
            params: { path },
            body: { environmentId: choice.environmentId || null },
          }),
        ),
      );
      continue;
    }
    if (choice.how === "type") {
      await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/variables", {
          params: { path: { org, project } },
          body: { name, kind: "secret", value: choice.value, environmentId: choice.environmentId || null },
        }),
      );
    }
    await once(
      unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/secrets/{name}", { params: { path } })),
    );
  }
  return input.kind === "browser" ? { ...input, config: { ...input.config, script } } : input;
}
