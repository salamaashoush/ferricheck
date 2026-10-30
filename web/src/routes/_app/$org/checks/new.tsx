import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { toast } from "sonner";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { CircleDot } from "lucide-react";
import { draftQuery, keys, locationsQuery, projectsQuery, recordingQuery } from "#/api/queries";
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

export const Route = createFileRoute("/_app/$org/checks/new")({
  validateSearch: z.object({
    kind: z.enum(KINDS).optional(),
    draft: z.string().optional(),
    recording: z.string().optional(),
  }),
  loaderDeps: ({ search }) => ({ draft: search.draft, recording: search.recording }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
      deps.draft ? context.queryClient.ensureQueryData(draftQuery(params.org, deps.draft)) : null,
      deps.recording ? context.queryClient.ensureQueryData(recordingQuery(params.org, deps.recording)) : null,
    ]),
  staticData: { crumb: "New check" },
  head: () => ({ meta: [{ title: "New check · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewCheck,
});

const SLOW = new Set<CheckKind>(["browser", "performance", "accessibility"]);

function NewCheck() {
  const { org } = Route.useParams();
  const { draft: draftId, recording: recordingId, kind: chosen } = Route.useSearch();
  const draft = useQuery({ ...draftQuery(org, draftId ?? ""), enabled: Boolean(draftId) }).data;
  const recording = useQuery({ ...recordingQuery(org, recordingId ?? ""), enabled: Boolean(recordingId) }).data;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  // Only the projects the caller may make checks in.
  const projects = useSuspenseQuery(projectsQuery(org)).data.filter((p) => p.can.includes("checks.edit"));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const kind: CheckKind | undefined = draftId || recordingId ? "browser" : chosen;

  if (!kind) {
    return (
      <Page>
        <PageHeader title="New check" description="Choose what to check. Every field after this depends on it." />
        <KindPicker org={org} />
      </Page>
    );
  }

  // Default to locations that have a runner, so a first check runs at once.
  const online = locations.filter((l) => l.status === "online").map((l) => l.id);
  const initial = defaults(
    draft?.projectId ?? recording?.projectId ?? projects[0]?.id ?? "",
    recording ? [recording.locationId] : online.slice(0, 1),
  );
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
  if (recording?.spec) {
    initial.browser.script = recording.spec;
    initial.browser.style = recording.style;
    initial.name = `Journey on ${new URL(recording.url).host}`;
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
            <Link to="/$org/checks/new" params={{ org }} className="text-link hover:underline">
              Change kind
            </Link>
          ),
        ]}
      />
      <CheckForm
        key={kind}
        org={org}
        onCancel={() => void navigate({ to: "/$org/checks", params: { org } })}
        initial={initial}
        submitLabel="Create check"
        recordAction={
          <Button type="button" variant="outline" size="sm" asChild>
            <Link to="/$org/recordings" params={{ org }} search={{ create: true }}>
              <CircleDot /> Record
            </Link>
          </Button>
        }
        onSubmit={async (input) => {
          const check = await unwrap(api.POST("/api/v1/orgs/{org}/checks", { params: { path: { org } }, body: input }));
          await queryClient.invalidateQueries({ queryKey: keys.checks(org) });
          toast.success(`${check.name} created; its first run starts now`);
          await navigate({ to: "/$org/checks/$checkId", params: { org, checkId: check.id } });
        }}
      />
    </Page>
  );
}
