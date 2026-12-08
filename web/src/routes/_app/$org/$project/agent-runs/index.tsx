import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Play } from "lucide-react";
import { useState } from "react";
import { browserProfilesQuery, keys, projectLocationsQuery } from "#/api/queries";
import { FormDialog } from "#/components/app/dialog";
import { AgentRunsSection } from "#/components/app/sections/agent-runs";
import { PageSkeleton } from "#/components/app/skeletons";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";
import { useRights } from "#/hooks/use-rights";
import { agentRunsSearch } from "#/lib/search";

const NO_PROFILE = "__none__";

export const Route = createFileRoute("/_app/$org/$project/agent-runs/")({
  validateSearch: agentRunsSearch,
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: AgentRuns,
});

function BrowserTaskDialog({
  org,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const profilesQuery = useQuery({ ...browserProfilesQuery(org, project), enabled: open });
  const profiles = profilesQuery.data ?? [];
  const online = locations.find((l) => l.status === "online") ?? locations[0];

  const [goal, setGoal] = useState("");
  const [url, setUrl] = useState("https://");
  const [locationId, setLocationId] = useState(online?.id ?? "");
  const [profile, setProfile] = useState(NO_PROFILE);
  const [schemaText, setSchemaText] = useState("");

  const reset = () => {
    setGoal("");
    setUrl("https://");
    setLocationId(online?.id ?? "");
    setProfile(NO_PROFILE);
    setSchemaText("");
  };

  const handleOpenChange = (next: boolean) => {
    if (!next) reset();
    onOpenChange(next);
  };

  const submit = async () => {
    const trimmedGoal = goal.trim();
    if (trimmedGoal.length < 5) {
      throw new Error("Describe the browser task goal in a sentence or two.");
    }
    const trimmedUrl = url.trim();
    let parsedUrl: URL;
    try {
      parsedUrl = new URL(trimmedUrl);
    } catch {
      throw new Error("Enter a valid http:// or https:// start URL.");
    }
    if (parsedUrl.protocol !== "http:" && parsedUrl.protocol !== "https:") {
      throw new Error("Enter a valid http:// or https:// start URL.");
    }
    if (!locationId) {
      throw new Error("Select a location to run the browser.");
    }

    let outputSchema: Record<string, unknown> | null = null;
    const trimmedSchema = schemaText.trim();
    if (trimmedSchema) {
      let parsed: unknown;
      try {
        parsed = JSON.parse(trimmedSchema);
      } catch (error) {
        throw new Error(`Output JSON Schema is not valid JSON${error instanceof Error ? `: ${error.message}` : "."}`, {
          cause: error,
        });
      }
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        throw new Error("Output JSON Schema must be a JSON object.");
      }
      outputSchema = parsed as Record<string, unknown>;
    }

    const response = await fetch(
      `/api/v1/orgs/${encodeURIComponent(org)}/projects/${encodeURIComponent(project)}/agent-runs`,
      {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          kind: "task",
          goal: trimmedGoal,
          url: trimmedUrl,
          locationId,
          profile: profile === NO_PROFILE ? null : profile,
          outputSchema,
        }),
      },
    );
    if (!response.ok) {
      const body = (await response.json().catch(() => undefined)) as { error?: { message?: string } } | undefined;
      throw new Error(body?.error?.message ?? `Failed to start browser task (${response.status})`);
    }
    const run = (await response.json()) as { id: string };
    await queryClient.invalidateQueries({ queryKey: keys.agentRuns(org) });
    await navigate({ to: "/$org/$project/agent-runs/$runId", params: { org, project, runId: run.id } });
  };

  return (
    <FormDialog
      open={open}
      onOpenChange={handleOpenChange}
      title="Run browser task"
      description="Start an autonomous browser workflow that completes your goal and returns a structured verdict and JSON data."
      submitLabel="Run task"
      errorTitle="Browser task did not start"
      onSubmit={submit}
    >
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="browser-task-goal">Goal</FieldLabel>
          <Textarea
            id="browser-task-goal"
            rows={3}
            placeholder="Open the billing page, verify the active plan and next renewal date, and extract both fields."
            value={goal}
            onChange={(event) => setGoal(event.target.value)}
          />
          <FieldDescription>
            Natural-language instructions for what the agent should verify or extract.
          </FieldDescription>
        </Field>

        <Field>
          <FieldLabel htmlFor="browser-task-url">Start URL</FieldLabel>
          <Input
            id="browser-task-url"
            type="url"
            placeholder="https://app.example.com"
            value={url}
            onChange={(event) => setUrl(event.target.value)}
          />
        </Field>

        <div className="grid gap-4 sm:grid-cols-2">
          <Field>
            <FieldLabel htmlFor="browser-task-location">Location</FieldLabel>
            <Select value={locationId} onValueChange={setLocationId} disabled={locations.length === 0}>
              <SelectTrigger id="browser-task-location" aria-label="Location">
                <SelectValue placeholder={locations.length === 0 ? "No locations available" : "Choose a location"} />
              </SelectTrigger>
              <SelectContent>
                {locations.map((loc) => (
                  <SelectItem key={loc.id} value={loc.id}>
                    {loc.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {locations.length === 0 && (
              <FieldDescription>No runner locations are configured for this project yet.</FieldDescription>
            )}
          </Field>

          <Field>
            <FieldLabel htmlFor="browser-task-profile">Browser profile</FieldLabel>
            <Select value={profile} onValueChange={setProfile} disabled={profilesQuery.isPending}>
              <SelectTrigger id="browser-task-profile" aria-label="Browser profile">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={NO_PROFILE}>None (ephemeral browser)</SelectItem>
                {profiles.map((item) => (
                  <SelectItem key={item.id} value={item.name}>
                    {item.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            {profilesQuery.isError ? (
              <FieldDescription className="text-bad-foreground">
                Could not load saved browser profiles. You can still run with an ephemeral browser.
              </FieldDescription>
            ) : profilesQuery.isPending ? (
              <FieldDescription>Loading saved browser profiles…</FieldDescription>
            ) : (
              <FieldDescription>Optional saved browser profile for pre-authenticated sessions.</FieldDescription>
            )}
          </Field>
        </div>

        <Field>
          <FieldLabel htmlFor="browser-task-schema">Output JSON Schema (optional)</FieldLabel>
          <Textarea
            id="browser-task-schema"
            rows={5}
            className="font-mono text-xs"
            placeholder={`{\n  "type": "object",\n  "properties": {\n    "plan": { "type": "string" },\n    "renewsAt": { "type": "string" }\n  },\n  "required": ["plan"]\n}`}
            value={schemaText}
            onChange={(event) => setSchemaText(event.target.value)}
          />
          <FieldDescription>
            When provided, the agent&apos;s final structured output is validated against this JSON Schema.
          </FieldDescription>
        </Field>
      </FieldGroup>
    </FormDialog>
  );
}

function AgentRuns() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  const rights = useRights(org);
  const canRunTask = rights.project(project, "sessions.run");
  const [taskOpen, setTaskOpen] = useState(false);

  return (
    <>
      <AgentRunsSection
        org={org}
        project={project}
        search={Route.useSearch()}
        onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
        extraActions={
          canRunTask && (
            <Button variant="outline" onClick={() => setTaskOpen(true)}>
              <Play className="size-3.5" aria-hidden="true" />
              Run browser task
            </Button>
          )
        }
      />
      {canRunTask && <BrowserTaskDialog org={org} project={project} open={taskOpen} onOpenChange={setTaskOpen} />}
    </>
  );
}
