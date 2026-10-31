import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { LogOut, Monitor } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { meQuery, sessionsQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { Timestamp } from "#/components/app/time";
import { TwoFactor } from "#/components/app/two-factor";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/account/security")({
  staticData: { crumb: "Security" },
  component: SecurityPage,
});

function Password({ hasPassword, providers }: { hasPassword: boolean; providers: string[] }) {
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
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
  return (
    <SettingsCard
      title={hasPassword ? "Password" : "Set a password"}
      description={
        providers.length > 0
          ? `You also sign in with ${providers.map((p) => (p === "github" ? "GitHub" : "Google")).join(" and ")}.`
          : "Changing it signs out every other session."
      }
      hint="At least 10 characters."
      save={{
        dirty: (!hasPassword || current !== "") && next !== "",
        pending: password.isPending,
        onSave: () => password.mutate(undefined),
        label: hasPassword ? "Change password" : "Set password",
      }}
      error={password.error}
      errorTitle="Password not changed"
    >
      <div className="grid max-w-xl gap-4 sm:grid-cols-2">
        <Field hidden={!hasPassword}>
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
        </Field>
      </div>
    </SettingsCard>
  );
}

function Sessions() {
  const sessions = useQuery(sessionsQuery);
  const revoke = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/me/sessions/{id}", { params: { path: { id } } })),
    { success: "Signed out", invalidates: [sessionsQuery.queryKey] },
  );
  return (
    <SettingsCard
      id="sessions"
      title="Sessions"
      description="Everywhere you are signed in. Sign out a device you do not recognise."
      list={
        <DataTable
          bare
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
                  <Truncate>{session.userAgent ?? "Unknown client"}</Truncate>
                </div>
              ),
            },
            {
              id: "address",
              header: "Address",
              hideBelow: "md",
              width: "w-36",
              cell: (session) => (
                <span className="font-mono type-meta text-muted-foreground">{session.ip ?? "Unknown"}</span>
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
      }
    />
  );
}

function SecurityPage() {
  const { data: me } = useSuspenseQuery(meQuery);
  return (
    <>
      <PageHeader title="Security" description="How you sign in, and everywhere you are signed in." />
      <Password hasPassword={me.user.hasPassword} providers={me.user.providers} />
      <div id="two-factor" className="mt-6 scroll-mt-20">
        <TwoFactor hasPassword={me.user.hasPassword} />
      </div>
      <Sessions />
    </>
  );
}
