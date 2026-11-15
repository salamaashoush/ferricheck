import { useQueryClient } from "@tanstack/react-query";
import { Share2 } from "lucide-react";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import { DialogField, FormDialog, KEEP_OPEN } from "#/components/app/dialog";
import { SecretReveal } from "#/components/app/secret-reveal";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { useRights } from "#/hooks/use-rights";

type Kind = Schemas["ShareKind"];

const WHAT: Record<Kind, string> = {
  run: "this run",
  suite_run: "this suite run",
  incident: "this incident",
  session: "this session's recording",
};

const DAYS = [1, 7, 30, 90, 365];

/**
 * Share one object outside the organization: a link that opens without
 * signing in, read only, for as many days as chosen within the plan's.
 * The link is shown once.
 */
export function ShareDialog({
  org,
  project,
  kind,
  objectId,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  kind: Kind;
  objectId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const [days, setDays] = useState("7");
  const [url, setUrl] = useState<string>();
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setDays("7");
          setUrl(undefined);
        }
      }}
      title={url ? "Copy the link" : `Share ${WHAT[kind]}`}
      description={
        url
          ? "Anyone with it sees what this page shows, read only, until it expires or someone revokes it under the project's Share links."
          : "Anyone with the link sees what this page shows, read only, with secrets redacted as here, and nothing else of the project."
      }
      submitLabel="Create link"
      errorTitle="Link not created"
      onSubmit={async () => {
        const made = await unwrap(
          api.POST("/api/v1/orgs/{org}/projects/{project}/share-links", {
            params: { path: { org, project } },
            body: { kind, objectId, expiresInDays: Number(days) },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "projects", project, "share-links"] });
        setUrl(made.url ?? undefined);
        return KEEP_OPEN;
      }}
      result={url && <SecretReveal title="Share link" value={url} />}
    >
      <Field>
        <FieldLabel htmlFor="share-days">Opens for</FieldLabel>
        <DialogField name="expiresInDays">
          {() => (
            <Select value={days} onValueChange={setDays}>
              <SelectTrigger id="share-days" aria-label="Opens for">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {DAYS.map((n) => (
                  <SelectItem key={n} value={String(n)}>
                    {n === 1 ? "1 day" : `${n} days`}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          )}
        </DialogField>
        <FieldDescription>Your plan sets the longest a link may stay open.</FieldDescription>
      </Field>
    </FormDialog>
  );
}

/** A Share button and its dialog, for whoever may share in the project. */
export function ShareButton({
  org,
  project,
  kind,
  objectId,
}: {
  org: string;
  project: string;
  kind: Kind;
  objectId: string;
}) {
  const rights = useRights(org);
  const [open, setOpen] = useState(false);
  if (!rights.project(project, "share_links.manage")) return null;
  return (
    <>
      <Button variant="outline" onClick={() => setOpen(true)}>
        <Share2 /> Share
      </Button>
      <ShareDialog org={org} project={project} kind={kind} objectId={objectId} open={open} onOpenChange={setOpen} />
    </>
  );
}
