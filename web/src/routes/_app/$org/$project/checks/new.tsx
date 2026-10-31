import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { CircleDot } from "lucide-react";
import { browserSessionQuery, draftQuery, keys, projectLocationsQuery } from "#/api/queries";
import { CheckForm, defaults } from "#/components/app/check-form";
import { KindPicker } from "#/components/app/check-form/kind-picker";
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
  "tcp",
  "dns",
  "ssl",
] as const satisfies readonly CheckKind[];

export const Route = createFileRoute("/_app/$org/$project/checks/new")({
  validateSearch: z.object({
    kind: z.enum(KINDS).optional(),
    draft: z.string().optional(),
    recording: z.string().optional(),
  }),
  loaderDeps: ({ search }) => ({ draft: search.draft, recording: search.recording }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
      deps.draft ? context.queryClient.ensureQueryData(draftQuery(params.org, params.project, deps.draft)) : null,
      deps.recording
        ? context.queryClient.ensureQueryData(browserSessionQuery(params.org, params.project, deps.recording))
        : null,
    ]),
  staticData: { crumb: "New check" },
  head: () => ({ meta: [{ title: "New check · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewCheck,
});

const SLOW = new Set<CheckKind>(["browser", "performance", "accessibility"]);

function NewCheck() {
  const { org, project } = Route.useParams();
  const { draft: draftId, recording: recordingId, kind: chosen } = Route.useSearch();
  const draft = useQuery({ ...draftQuery(org, project, draftId ?? ""), enabled: Boolean(draftId) }).data;
  const recording = useQuery({
    ...browserSessionQuery(org, project, recordingId ?? ""),
    enabled: Boolean(recordingId),
  }).data;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const kind: CheckKind | undefined = draftId || recordingId ? "browser" : chosen;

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
  if (draft?.script) {
    initial.browser.script = draft.script;
    initial.browser.style = "script";
    initial.name = draft.goal.slice(0, 80);
  }
  if (recording?.recording?.spec) {
    initial.browser.script = recording.recording.spec;
    initial.browser.style = recording.recording.style;
    initial.name = `Journey on ${recording.url ? new URL(recording.url).host : "the site"}`;
    initial.browser.context.device = recording.device ?? "";
    initial.browser.context.viewportWidth = recording.viewport?.width;
    initial.browser.context.viewportHeight = recording.viewport?.height;
  }
  return (
    <Page>
      <PageHeader
        title="New check"
        meta={[
          <>
            <KindIcon kind={kind} className="text-muted-foreground" />
            {kindLabel(kind)}
          </>,
          !draftId && !recordingId && (
            <Link to="/$org/$project/checks/new" params={{ org, project }} className="text-link hover:underline">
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
        onSubmit={async (input) => {
          const check = await unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/checks", {
              params: { path: { org, project } },
              body: input,
            }),
          );
          await queryClient.invalidateQueries({ queryKey: keys.checks(org) });
          toast.success(`${check.name} created; its first run starts now`);
          await navigate({ to: "/$org/$project/checks/$checkId", params: { org, project, checkId: check.id } });
        }}
      />
    </Page>
  );
}
