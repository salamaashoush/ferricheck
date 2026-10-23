import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ApiError, api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, visualSettingsQuery } from "#/api/queries";
import { FormSection } from "#/components/app/form";
import { Button } from "#/components/ui/button";
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
  FieldLegend,
  FieldSet,
} from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { RadioGroup, RadioGroupItem } from "#/components/ui/radio-group";
import { Spinner } from "#/components/ui/spinner";
import { useAction } from "#/hooks/use-action";
import { ActionError } from "#/components/app/inline-alert";

type Settings = Schemas["VisualSettings"];

function Choice({ value, id, title, description }: { value: string; id: string; title: string; description: string }) {
  return (
    <Field orientation="horizontal">
      <RadioGroupItem value={value} id={id} />
      <FieldContent>
        <FieldLabel htmlFor={id} className="font-normal">
          {title}
        </FieldLabel>
        <FieldDescription>{description}</FieldDescription>
      </FieldContent>
    </Field>
  );
}

/**
 * Where a project keeps its screenshot baselines, the branch the others
 * fall back to and merge into, and what a screenshot without a baseline
 * does to its test.
 */
export function VisualSettingsSection({ org, projectId, admin }: { org: string; projectId: string; admin: boolean }) {
  const { data: saved } = useSuspenseQuery(visualSettingsQuery(org, projectId));
  const [settings, setSettings] = useState<Settings>(saved);
  const [branchError, setBranchError] = useState<string>();
  const changed =
    settings.baselines !== saved.baselines || settings.branch !== saved.branch || settings.missing !== saved.missing;
  const save = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{id}/visual", {
          params: { path: { org, id: projectId } },
          body: { ...settings, branch: settings.branch.trim() },
        }),
      ),
    {
      success: "Visual testing settings saved",
      invalidates: [keys.visual(org)],
      onSuccess: (next) => setSettings(next),
      inline: true,
    },
  );
  const managed = settings.baselines === "managed";
  return (
    <form
      method="post"
      className="mt-8"
      onSubmit={(event) => {
        event.preventDefault();
        setBranchError(undefined);
        save.mutate(undefined, {
          onError: (error) => {
            if (error instanceof ApiError && error.field === "branch") setBranchError(error.message);
          },
        });
      }}
    >
      <FormSection
        title="Visual testing"
        description={
          admin
            ? "How toHaveScreenshot comparisons in this project's suites are judged and approved. Browser checks always keep their baselines here."
            : "How toHaveScreenshot comparisons are judged. Only owners and admins can change this."
        }
        actions={
          admin && (
            <Button type="submit" size="sm" disabled={!changed || save.isPending}>
              {save.isPending && <Spinner />}
              {save.isPending ? "Saving…" : "Save settings"}
            </Button>
          )
        }
      >
        {!branchError && <ActionError action={save} title="Settings not saved" />}
        <FieldSet disabled={!admin}>
          <FieldLegend variant="label">Baselines</FieldLegend>
          <RadioGroup
            value={settings.baselines}
            onValueChange={(value) => setSettings({ ...settings, baselines: value as Settings["baselines"] })}
          >
            <Choice
              value="repository"
              id="baselines-repository"
              title="In the repository"
              description="Suites ship the snapshots they commit. Runs show each comparison; baselines change by committing new ones."
            />
            <Choice
              value="managed"
              id="baselines-managed"
              title="Managed by ferricheck"
              description="Kept per branch and approved in review. A branch falls back to the default branch's baselines until it has its own."
            />
          </RadioGroup>
        </FieldSet>
        <Field data-invalid={branchError ? true : undefined}>
          <FieldLabel htmlFor="visual-branch">Default branch</FieldLabel>
          <Input
            id="visual-branch"
            className="w-56 font-mono"
            value={settings.branch}
            disabled={!admin}
            aria-invalid={branchError ? true : undefined}
            onChange={(event) => setSettings({ ...settings, branch: event.target.value })}
          />
          {branchError ? (
            <FieldError>{branchError}</FieldError>
          ) : (
            <FieldDescription>
              Other branches fall back to its baselines and merge into it; browser checks compare against it.
            </FieldDescription>
          )}
        </Field>
        <FieldSet disabled={!admin || !managed}>
          <FieldLegend variant="label">A screenshot with no baseline</FieldLegend>
          <RadioGroup
            value={settings.missing}
            onValueChange={(value) => setSettings({ ...settings, missing: value as Settings["missing"] })}
          >
            <Choice
              value="new"
              id="missing-new"
              title="Is recorded as new"
              description="The test passes, and the screenshot waits in review to become the baseline."
            />
            <Choice
              value="fail"
              id="missing-fail"
              title="Fails its test"
              description="The test fails until someone approves the screenshot as its baseline."
            />
          </RadioGroup>
        </FieldSet>
      </FormSection>
    </form>
  );
}
