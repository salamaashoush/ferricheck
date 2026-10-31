import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { announcementsQuery, keys, maintenanceQuery, statusComponentsQuery, statusPagesQuery } from "#/api/queries";
import { DialogField, FormDialog } from "#/components/app/dialog";
import { NotifyField } from "#/components/app/status-reports";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldDescription, FieldLabel, FieldLegend, FieldSet } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Textarea } from "#/components/ui/textarea";
import { when } from "#/lib/format";

type Window = Schemas["MaintenanceWindow"];

/** "Nov 2, 2026, 2:00 AM to 3:00 AM": when a window's first occurrence runs. */
export const windowSpan = (window: { startsAt: string; endsAt: string }) =>
  `${when(window.startsAt)} to ${when(window.endsAt)}`;

/**
 * Announces a maintenance window on a status page: from a page, picking the
 * window, or from a window, picking the page. The components following the
 * window's checks start out ticked.
 */
export function AnnounceDialog({
  org,
  page: fixedPage,
  window: fixedWindow,
  open,
  onOpenChange,
}: {
  org: string;
  page?: { id: string; title: string };
  window?: Window;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const queryClient = useQueryClient();
  const pages = useQuery({ ...statusPagesQuery(org), enabled: open && !fixedPage });
  const windows = useQuery({ ...maintenanceQuery(org, null), enabled: open && !fixedWindow });
  const announced = useQuery({ ...announcementsQuery(org, fixedPage?.id ?? ""), enabled: open && Boolean(fixedPage) });
  const taken = new Set((announced.data ?? []).map((a) => a.windowId));
  const upcoming = (windows.data ?? []).filter(
    (w) => !taken.has(w.id) && (w.recurrence !== "none" || new Date(w.endsAt).getTime() > Date.now()),
  );
  const [pickedPage, setPickedPage] = useState<string>();
  const [pickedWindow, setPickedWindow] = useState<string>();
  const page = fixedPage ?? pages.data?.find((p) => p.id === pickedPage) ?? pages.data?.[0];
  const window = fixedWindow ?? upcoming.find((w) => w.id === pickedWindow) ?? upcoming[0];
  const components = useQuery({ ...statusComponentsQuery(org, page?.id ?? ""), enabled: open && Boolean(page) });
  const followed = (components.data ?? []).filter(
    (c) =>
      window &&
      c.checks.length > 0 &&
      (window.everyCheck || c.checks.some((check) => window.checkIds.includes(check.id))),
  );
  const [title, setTitle] = useState<string>();
  const [message, setMessage] = useState("");
  const [ticked, setTicked] = useState<string[]>();
  const [notify, setNotify] = useState(true);
  const shownTitle = title ?? window?.name ?? "";
  const shownTicked = ticked ?? followed.map((c) => c.id);
  const reset = () => {
    setPickedPage(undefined);
    setPickedWindow(undefined);
    setTitle(undefined);
    setMessage("");
    setTicked(undefined);
    setNotify(true);
  };
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) reset();
      }}
      size="lg"
      title={
        fixedPage ? `Announce maintenance on ${fixedPage.title}` : `Announce ${fixedWindow?.name ?? "maintenance"}`
      }
      description="Readers see it scheduled now, then in progress and completed at the window's times. Subscribers hear of each step."
      submitLabel="Announce"
      errorTitle="Not announced"
      submitDisabled={!page || !window || !shownTitle.trim() || !message.trim()}
      onSubmit={async () => {
        if (!page || !window) return;
        await unwrap(
          api.POST("/api/v1/orgs/{org}/status-pages/{id}/announcements", {
            params: { path: { org, id: page.id } },
            body: {
              windowId: window.id,
              title: shownTitle.trim(),
              message: message.trim(),
              componentIds: shownTicked,
              notify,
            },
          }),
        );
        await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "status-pages"] });
      }}
    >
      {!fixedPage && (
        <Field>
          <FieldLabel>Status page</FieldLabel>
          <Select
            value={page?.id}
            onValueChange={(id) => {
              setPickedPage(id);
              setTicked(undefined);
            }}
          >
            <SelectTrigger aria-label="Status page">
              <SelectValue placeholder={pages.isPending ? "Loading…" : "No status pages yet"} />
            </SelectTrigger>
            <SelectContent>
              {(pages.data ?? []).map((p) => (
                <SelectItem key={p.id} value={p.id}>
                  {p.title}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </Field>
      )}
      {!fixedWindow && (
        <Field>
          <FieldLabel>Maintenance window</FieldLabel>
          <DialogField
            name="windowId"
            description={window ? windowSpan(window) : "Add a maintenance window first; it decides the times."}
          >
            {() => (
              <Select
                value={window?.id}
                onValueChange={(id) => {
                  setPickedWindow(id);
                  setTitle(undefined);
                  setTicked(undefined);
                }}
              >
                <SelectTrigger aria-label="Maintenance window">
                  <SelectValue placeholder={windows.isPending ? "Loading…" : "No upcoming windows"} />
                </SelectTrigger>
                <SelectContent>
                  {upcoming.map((w) => (
                    <SelectItem key={w.id} value={w.id}>
                      {w.name}
                      {w.projectSlug ? ` (${w.projectSlug})` : ""}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
          </DialogField>
        </Field>
      )}
      <Field>
        <FieldLabel htmlFor="announce-title">Title</FieldLabel>
        <DialogField name="title">
          {(error) => (
            <Input
              id="announce-title"
              value={shownTitle}
              onChange={(event) => setTitle(event.target.value)}
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      {(components.data ?? []).length > 0 && (
        <FieldSet>
          <FieldLegend variant="label">Components under maintenance</FieldLegend>
          <FieldDescription>They show as under maintenance while it runs, and nothing before.</FieldDescription>
          <div className="flex flex-col gap-2">
            {(components.data ?? []).map((component) => (
              <label key={component.id} className="flex cursor-pointer items-center gap-3">
                <Checkbox
                  checked={shownTicked.includes(component.id)}
                  onCheckedChange={(next) =>
                    setTicked(
                      next === true ? [...shownTicked, component.id] : shownTicked.filter((id) => id !== component.id),
                    )
                  }
                />
                <span>{component.name}</span>
              </label>
            ))}
          </div>
        </FieldSet>
      )}
      <Field>
        <FieldLabel htmlFor="announce-message">Message</FieldLabel>
        <DialogField name="message">
          {(error) => (
            <Textarea
              id="announce-message"
              value={message}
              onChange={(event) => setMessage(event.target.value)}
              placeholder="What your users will notice while it runs, such as payments being read only."
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <NotifyField checked={notify} onChange={setNotify} />
    </FormDialog>
  );
}
