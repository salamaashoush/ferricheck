import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { LogOut, Monitor } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { meQuery, sessionsQuery } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import { FormSection } from "#/components/app/form";
import { InlineAlert, ActionError } from "#/components/app/inline-alert";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { SettingsLayout } from "#/components/app/settings-nav";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { TwoFactor } from "#/components/app/two-factor";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Switch } from "#/components/ui/switch";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/account")({
  staticData: { crumb: "Account" },
  head: () => ({ meta: [{ title: "Account · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: Account,
});

function Account() {
  const { org } = Route.useParams();
  const { data: me } = useSuspenseQuery(meQuery);
  const sessions = useQuery(sessionsQuery);
  const [name, setName] = useState(me.user.name);
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const rename = useAction(() => unwrap(api.PATCH("/api/v1/me", { body: { name } })), {
    success: "Saved",
    invalidates: [meQuery.queryKey],
    inline: true,
  });
  const password = useAction(
    () => unwrap(api.POST("/api/v1/me/password", { body: { currentPassword: current, newPassword: next } })),
    {
      success: "Password saved; other sessions were signed out",
      invalidates: [sessionsQuery.queryKey, meQuery.queryKey],
      onSuccess: () => {
        setCurrent("");
        setNext("");
      },
      inline: true,
    },
  );
  const digest = useAction((weeklyDigest: boolean) => unwrap(api.PATCH("/api/v1/me", { body: { weeklyDigest } })), {
    invalidates: [meQuery.queryKey],
  });
  const resend = useAction(() => unwrap(api.POST("/api/v1/me/resend-verification")), {
    success: "Check your inbox",
  });
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/me/sessions/{id}", { params: { path: { id } } })),
    {
      success: "Signed out",
      invalidates: [sessionsQuery.queryKey],
    },
  );
  return (
    <SettingsLayout org={org}>
      <Narrow>
        <PageHeader title="Account" meta={[me.user.email]} />
        {!me.user.emailVerified && (
          <InlineAlert
            tone="warn"
            title="Email not confirmed"
            className="mb-8"
            action={
              <Button size="sm" variant="outline" onClick={() => resend.mutate(undefined)} disabled={resend.isPending}>
                Resend link
              </Button>
            }
          >
            Confirm it so alerts and password resets reach you.
          </InlineAlert>
        )}
        <FormSection
          title="Profile"
          description="Your name in comments, acknowledgements and the audit log."
          actions={
            <Button size="sm" onClick={() => rename.mutate(undefined)} disabled={!name.trim() || rename.isPending}>
              Save
            </Button>
          }
        >
          <ActionError action={rename} title="Name not saved" />
          <Field>
            <FieldLabel htmlFor="name">Name</FieldLabel>
            <Input id="name" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
        </FormSection>
        <FormSection
          title={me.user.hasPassword ? "Password" : "Set a password"}
          description={
            me.user.providers.length > 0
              ? `You also sign in with ${me.user.providers.map((p) => (p === "github" ? "GitHub" : "Google")).join(" and ")}.`
              : "Changing it signs out every other session."
          }
          actions={
            <Button
              size="sm"
              onClick={() => password.mutate(undefined)}
              disabled={(me.user.hasPassword && !current) || next.length < 10 || password.isPending}
            >
              Change password
            </Button>
          }
        >
          <ActionError action={password} title="Password not changed" />
          <Field hidden={!me.user.hasPassword}>
            <FieldLabel htmlFor="current">Current password</FieldLabel>
            <Input
              id="current"
              type="password"
              autoComplete="current-password"
              value={current}
              onChange={(e) => setCurrent(e.target.value)}
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="next">New password</FieldLabel>
            <Input
              id="next"
              type="password"
              autoComplete="new-password"
              value={next}
              onChange={(e) => setNext(e.target.value)}
            />
            <FieldDescription>At least 10 characters.</FieldDescription>
          </Field>
        </FormSection>
        <div id="two-factor" className="mt-8 scroll-mt-16">
          <TwoFactor hasPassword={me.user.hasPassword} />
        </div>
        <FormSection title="Email" description="What ferricheck sends you besides alerts.">
          <Field orientation="horizontal" className="justify-between">
            <div className="flex flex-col gap-1">
              <FieldLabel htmlFor="digest">Weekly digest</FieldLabel>
              <FieldDescription>Uptime, incidents and the least reliable checks, every week.</FieldDescription>
            </div>
            <Switch
              id="digest"
              checked={me.user.preferences.weeklyDigest}
              onCheckedChange={(on) => digest.mutate(on)}
            />
          </Field>
        </FormSection>
        <Section id="sessions" title="Sessions" description="Everywhere you are signed in.">
          <DataTable
            label="Sessions"
            rows={sessions.data}
            loading={sessions.isPending}
            error={sessions.error}
            rowKey={(session) => session.id}
            columns={[
              {
                id: "client",
                header: "Client",
                grow: true,
                cell: (session) => (
                  <div className="flex min-w-0 items-center gap-2.5">
                    <Monitor className="size-4 shrink-0 text-faint" />
                    <div className="flex min-w-0 flex-col">
                      <span className="truncate">{session.userAgent ?? "Unknown client"}</span>
                      <span className="truncate font-mono type-meta text-faint">{session.ip ?? "Unknown address"}</span>
                    </div>
                  </div>
                ),
              },
              {
                id: "seen",
                header: "Active",
                align: "end",
                hideBelow: "sm",
                cell: (session) => <Timestamp iso={session.lastSeenAt} className="text-muted-foreground" />,
              },
              {
                id: "action",
                header: <span className="sr-only">Sign out</span>,
                align: "end",
                cell: (session) =>
                  session.current ? (
                    <span className="type-meta text-faint">This device</span>
                  ) : (
                    <Button variant="ghost" size="sm" onClick={() => revoke.mutate(session.id)}>
                      <LogOut /> Sign out
                    </Button>
                  ),
              },
            ]}
          />
        </Section>
      </Narrow>
    </SettingsLayout>
  );
}
