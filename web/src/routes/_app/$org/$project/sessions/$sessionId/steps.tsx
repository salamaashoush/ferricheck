import { Link, createFileRoute, notFound } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Check, Copy, Download, Save } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";
import { api, unwrap } from "#/api/client";
import { browserSessionQuery, keys, meQuery, sessionExportQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import type { CodeLanguage } from "#/components/app/code/syntax";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { Panel, Section } from "#/components/app/page";
import { LiveSteps } from "#/components/app/recorder/panel";
import {
  KeptSecrets,
  TreatAsSecretButton,
  TreatAsSecretDialog,
  fieldOf,
  typesAValue,
} from "#/components/app/recorder/secrets";
import { useLive } from "#/components/app/session/live";
import { SegmentedControl } from "#/components/app/toolbar";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Spinner } from "#/components/ui/spinner";
import { useAction } from "#/hooks/use-action";
import { isOpen, may } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";

type ExportFormat = "ferridriver" | "playwright" | "rust" | "gherkin";

const EXPORT_TARGETS: { value: ExportFormat; label: string; language: CodeLanguage }[] = [
  { value: "ferridriver", label: "Ferridriver TS", language: "typescript" },
  { value: "playwright", label: "Playwright .spec.ts", language: "typescript" },
  { value: "rust", label: "Rust #[ferritest]", language: "text" },
  { value: "gherkin", label: "BDD Gherkin .feature", language: "gherkin" },
];

export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/steps")({
  loader: async ({ context, params }) => {
    const session = await context.queryClient.ensureQueryData(
      browserSessionQuery(params.org, params.project, params.sessionId),
    );
    if (!session.recorder) throw notFound();
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Steps") }] }),
  pendingComponent: () => <PanelSkeleton shape="panel" />,
  component: StepsTab,
});

/** What the recorder wrote: the steps as they come while it records, the check's script once it ended. */
function StepsTab() {
  const { org, project, sessionId } = Route.useParams();
  const { data: session } = useSuspenseQuery(browserSessionQuery(org, project, sessionId));
  const me = useQuery(meQuery).data?.user.id;
  const live = useLive();
  if (isOpen(session)) {
    const driving = session.driver?.userId !== undefined && session.driver.userId === me;
    return (
      <>
        <PanelToolbar description="Each click, entry and assertion in the live view becomes a step of the check. A value typed into a password field is read from process.env instead." />
        <LiveSteps steps={live.steps} send={live.send} driving={driving && live.connection === "live"} />
      </>
    );
  }
  const spec = session.recording?.spec;
  const secrets = session.recording?.secrets ?? [];
  return (
    <>
      <PanelToolbar description="Export the recorded journey as runnable test code or turn it directly into a scheduled check." />
      {spec ? (
        <>
          {secrets.length > 0 && (
            <Section
              id="secrets"
              title="Kept out of the spec"
              description="Typed into secret fields, so the spec reads them from process.env. Use as check saves each as a secret or maps it to one."
            >
              <KeptSecrets secrets={secrets} />
            </Section>
          )}
          {may(session, "edit_recording") && <TypedValues org={org} project={project} session={session} />}
          <CodegenExportSection org={org} project={project} sessionId={sessionId} fallbackSpec={spec} />
        </>
      ) : (
        <Panel>
          <EmptyState
            variant="inline"
            title="Nothing was recorded."
            description="The recording was discarded, or ended before it wrote a step."
          />
        </Panel>
      )}
    </>
  );
}

function CodegenExportSection({
  org,
  project,
  sessionId,
  fallbackSpec,
}: {
  org: string;
  project: string;
  sessionId: string;
  fallbackSpec: string;
}) {
  const [format, setFormat] = useState<ExportFormat>("ferridriver");
  const [copied, setCopied] = useState(false);
  const exported = useQuery(sessionExportQuery(org, project, sessionId, format));
  const target = EXPORT_TARGETS.find((item) => item.value === format) ?? EXPORT_TARGETS[0]!;
  const code = exported.data?.code ?? (format === "ferridriver" ? fallbackSpec : "");
  const filename = exported.data?.filename ?? (format === "ferridriver" ? "recording.spec.ts" : "");

  const handleCopy = () => {
    if (!code) return;
    void navigator.clipboard.writeText(code).then(() => {
      setCopied(true);
      toast.success("Code copied");
      setTimeout(() => setCopied(false), 1500);
    });
  };

  const handleDownload = () => {
    if (!code) return;
    const blob = new Blob([code], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = filename || `recording-${format}.txt`;
    document.body.appendChild(anchor);
    anchor.click();
    anchor.remove();
    URL.revokeObjectURL(url);
  };

  return (
    <Section id="spec" title="Export recorded code">
      <div className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <SegmentedControl
            label="Export target"
            size="sm"
            value={format}
            onChange={setFormat}
            items={EXPORT_TARGETS.map((item) => ({ value: item.value, label: item.label }))}
          />
          <div className="flex flex-wrap items-center gap-1.5">
            {filename && (
              <Badge variant="outline" className="font-mono text-[11px] font-normal text-muted-foreground">
                {filename}
              </Badge>
            )}
            <Button type="button" variant="outline" size="sm" disabled={!code} onClick={handleCopy}>
              {copied ? <Check /> : <Copy />}
              {copied ? "Copied" : "Copy"}
            </Button>
            <Button type="button" variant="outline" size="sm" disabled={!code} onClick={handleDownload}>
              <Download /> Download
            </Button>
            <Button size="sm" asChild>
              <Link to="/$org/$project/checks/new" params={{ org, project }} search={{ recording: sessionId }}>
                <Save /> Use as check
              </Link>
            </Button>
          </div>
        </div>
        {exported.isError && (
          <InlineAlert tone="bad" title="Couldn't generate code for this target">
            {exported.error.message}
          </InlineAlert>
        )}
        {exported.isPending && !code ? (
          <Panel className="flex items-center justify-center gap-2 py-12 text-muted-foreground">
            <Spinner /> Generating {target.label}…
          </Panel>
        ) : (
          code && <CodeBlock code={code} language={target.language} label={`Copy ${target.label}`} />
        )}
      </div>
    </Section>
  );
}

/** The values the recording's steps typed in clear, each of which can still be made a secret. */
function TypedValues({ org, project, session }: { org: string; project: string; session: BrowserSession }) {
  const [step, setStep] = useState<number>();
  const actions = (session.recording?.actions ?? []) as Record<string, unknown>[];
  const typed = actions.flatMap((action, index) => (typesAValue(action) ? [{ index, field: fieldOf(action) }] : []));
  const keep = useAction(
    ({ index, name }: { index: number; name: string }) =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions/{id}/secrets", {
          params: { path: { org, project, id: session.id } },
          body: { step: index, name },
        }),
      ),
    {
      success: (_, { name }) => `The spec reads it as process.env.${name}`,
      invalidates: [keys.sessions(org)],
      inline: true,
    },
  );
  if (typed.length === 0) return null;
  const field = typed.find((value) => value.index === step)?.field;
  return (
    <Section
      id="typed"
      title="Typed in clear"
      description="Values the spec holds as typed. Treat one as secret to read it from process.env instead."
    >
      <ul aria-label="Typed in clear" className="divide-y rounded-lg border bg-card">
        {typed.map((value) => (
          <li key={value.index} className="flex min-h-11 items-center gap-3 px-3">
            <span className="w-5 shrink-0 text-right type-meta text-faint tabular-nums">{value.index + 1}</span>
            <span className="min-w-0 flex-1 truncate">{value.field ?? "A field"}</span>
            <TreatAsSecretButton label={value.field} onClick={() => setStep(value.index)} />
          </li>
        ))}
      </ul>
      <TreatAsSecretDialog
        key={step}
        open={step !== undefined}
        onOpenChange={(open) => !open && setStep(undefined)}
        field={field}
        onKeep={(name) => step !== undefined && keep.mutateAsync({ index: step, name })}
      />
    </Section>
  );
}
