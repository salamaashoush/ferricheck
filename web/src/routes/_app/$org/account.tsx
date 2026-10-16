import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { LogOut, Monitor } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { meQuery, sessionsQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
import { Alert, AlertDescription } from "#/components/ui/alert";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "#/components/ui/field";
import { Switch } from "#/components/ui/switch";
import { Input } from "#/components/ui/input";
import { ago } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/account")({
  head: () => ({ meta: [{ title: "Account · ferricheck" }] }),
  component: Account,
});

function Account() {
  const { data: me } = useSuspenseQuery(meQuery);
  const sessions = useQuery(sessionsQuery);
  const [name, setName] = useState(me.user.name);
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const rename = useAction(() => unwrap(api.PATCH("/api/v1/me", { body: { name } })), {
    success: "Saved",
    invalidates: [meQuery.queryKey],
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
    <Page className="max-w-3xl">
      <PageHeader title="Account" description={me.user.email} />
      <div className="flex flex-col gap-6">
        {!me.user.emailVerified && (
          <Alert>
            <AlertDescription className="flex items-center justify-between gap-4">
              Confirm your email so alerts and password resets reach you.
              <Button size="sm" variant="outline" onClick={() => resend.mutate(undefined)} disabled={resend.isPending}>
                Resend link
              </Button>
            </AlertDescription>
          </Alert>
        )}
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Profile</CardTitle>
          </CardHeader>
          <CardContent>
            <Field>
              <FieldLabel htmlFor="name">Name</FieldLabel>
              <Input id="name" value={name} onChange={(e) => setName(e.target.value)} />
            </Field>
          </CardContent>
          <CardFooter className="justify-end">
            <Button onClick={() => rename.mutate(undefined)} disabled={!name.trim() || rename.isPending}>
              Save
            </Button>
          </CardFooter>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">{me.user.hasPassword ? "Password" : "Set a password"}</CardTitle>
            {me.user.providers.length > 0 && (
              <CardDescription>
                You also sign in with{" "}
                {me.user.providers.map((p) => (p === "github" ? "GitHub" : "Google")).join(" and ")}.
              </CardDescription>
            )}
          </CardHeader>
          <CardContent>
            <FieldGroup>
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
              </Field>
            </FieldGroup>
          </CardContent>
          <CardFooter className="justify-end">
            <Button
              onClick={() => password.mutate(undefined)}
              disabled={(me.user.hasPassword && !current) || next.length < 10 || password.isPending}
            >
              Change password
            </Button>
          </CardFooter>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Email</CardTitle>
          </CardHeader>
          <CardContent>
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
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle className="text-base">Sessions</CardTitle>
            <CardDescription>Everywhere you are signed in.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col divide-y">
            {(sessions.data ?? []).map((session) => (
              <div key={session.id} className="flex items-center gap-3 py-3 text-sm">
                <Monitor className="size-4 text-muted-foreground" />
                <div className="min-w-0 flex-1">
                  <div className="truncate">{session.userAgent ?? "Unknown client"}</div>
                  <div className="text-xs text-muted-foreground">
                    {session.ip ?? "unknown address"} · active {ago(session.lastSeenAt)}
                  </div>
                </div>
                {session.current ? (
                  <Badge variant="secondary">This device</Badge>
                ) : (
                  <Button variant="ghost" size="sm" onClick={() => revoke.mutate(session.id)}>
                    <LogOut /> Sign out
                  </Button>
                )}
              </div>
            ))}
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
