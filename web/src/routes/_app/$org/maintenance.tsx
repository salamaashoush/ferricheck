import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CalendarClock, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { checksQuery, keys, maintenanceQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Checkbox } from "#/components/ui/checkbox";
import { Field, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { ScrollArea } from "#/components/ui/scroll-area";
import { duration, when } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/maintenance")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(maintenanceQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Maintenance · ferricheck" }] }),
  component: Maintenance,
});

/** `datetime-local` wants local time without a zone. */
function local(date: Date): string {
  const offset = date.getTimezoneOffset() * 60_000;
  return new Date(date.getTime() - offset).toISOString().slice(0, 16);
}

function Maintenance() {
  const { org } = Route.useParams();
  const { data: windows } = useSuspenseQuery(maintenanceQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const now = new Date();
  const [name, setName] = useState("");
  const [startsAt, setStartsAt] = useState(local(now));
  const [endsAt, setEndsAt] = useState(local(new Date(now.getTime() + 3_600_000)));
  const [selected, setSelected] = useState<string[]>([]);
  const invalidates = [[...keys.org(org), "maintenance"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/maintenance", {
          params: { path: { org } },
          body: {
            name,
            startsAt: new Date(startsAt).toISOString(),
            endsAt: new Date(endsAt).toISOString(),
            checkIds: selected,
          },
        }),
      ),
    {
      success: "Maintenance scheduled",
      invalidates,
      onSuccess: () => {
        setName("");
        setSelected([]);
      },
    },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id } } })),
    {
      success: "Removed",
      invalidates,
    },
  );
  const checkName = new Map(checks.map((c) => [c.id, c.name]));
  return (
    <Page className="max-w-5xl">
      <PageHeader
        title="Maintenance"
        description="During a window checks keep running and recording, but nobody is alerted and the runs are marked."
      />
      <div className="grid gap-6 lg:grid-cols-[1fr_380px]">
        <div className="flex flex-col gap-3">
          {windows.length === 0 && (
            <p className="rounded-lg border py-10 text-center text-sm text-muted-foreground">No windows scheduled.</p>
          )}
          {windows.map((window) => (
            <Card key={window.id} className="py-4">
              <CardContent className="flex items-start gap-3 px-4">
                <CalendarClock className="mt-0.5 size-4 text-muted-foreground" />
                <div className="flex-1">
                  <div className="flex items-center gap-2 font-medium">
                    {window.name}
                    {window.active && <Badge className="bg-warning text-black">Active</Badge>}
                  </div>
                  <div className="text-sm text-muted-foreground">
                    {when(window.startsAt)} to {when(window.endsAt)} ({duration(window.startsAt, window.endsAt)})
                  </div>
                  <div className="mt-1 text-xs text-muted-foreground">
                    {window.checkIds.length === 0
                      ? "Every check"
                      : window.checkIds.map((id) => checkName.get(id) ?? "deleted").join(", ")}
                  </div>
                </div>
                <Button variant="ghost" size="icon-sm" onClick={() => remove.mutate(window.id)} aria-label="Remove">
                  <Trash2 />
                </Button>
              </CardContent>
            </Card>
          ))}
        </div>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Schedule a window</CardTitle>
            <CardDescription>Times are in your time zone.</CardDescription>
          </CardHeader>
          <CardContent>
            <FieldGroup>
              <Field>
                <FieldLabel htmlFor="mw-name">Name</FieldLabel>
                <Input
                  id="mw-name"
                  placeholder="Database upgrade"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              </Field>
              <div className="grid grid-cols-2 gap-2">
                <Field>
                  <FieldLabel htmlFor="mw-start">Starts</FieldLabel>
                  <Input
                    id="mw-start"
                    type="datetime-local"
                    value={startsAt}
                    onChange={(e) => setStartsAt(e.target.value)}
                  />
                </Field>
                <Field>
                  <FieldLabel htmlFor="mw-end">Ends</FieldLabel>
                  <Input id="mw-end" type="datetime-local" value={endsAt} onChange={(e) => setEndsAt(e.target.value)} />
                </Field>
              </div>
              <Field>
                <FieldLabel>Checks (none selected means all)</FieldLabel>
                <ScrollArea className="h-48 rounded-md border p-2">
                  {checks.map((check) => (
                    <label key={check.id} className="flex items-center gap-2 py-1 text-sm">
                      <Checkbox
                        checked={selected.includes(check.id)}
                        onCheckedChange={(on) =>
                          setSelected(on ? [...selected, check.id] : selected.filter((id) => id !== check.id))
                        }
                      />
                      {check.name}
                    </label>
                  ))}
                </ScrollArea>
              </Field>
              <Button onClick={() => create.mutate(undefined)} disabled={!name.trim() || create.isPending}>
                <Plus /> Schedule
              </Button>
            </FieldGroup>
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
