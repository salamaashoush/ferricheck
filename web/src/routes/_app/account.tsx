import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { LogOut, Monitor, Moon, Sun } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { meQuery, orgQuery, projectsQuery, sessionsQuery } from "#/api/queries";
import { cookie, lastOrganization } from "#/lib/session";
import { titleOf } from "#/lib/trail";
import { DataTable, Truncate } from "#/components/app/data-table";
import { InlineAlert } from "#/components/app/inline-alert";
import { Page, PageHeader } from "#/components/app/page";
import { MyOnCall, PagingRules, PushBrowsers } from "#/components/app/paging-settings";
import { LeaveOrganization } from "#/components/app/project-lifecycle";
import { RadioCards } from "#/components/app/radio-cards";
import { CardGuard, SettingsCard, useDraft } from "#/components/app/settings";
import { AppShell } from "#/components/app/shell";
import { PageSkeleton } from "#/components/app/skeletons";
import { useThemePreference } from "#/components/app/theme";
import type { ThemeChoice } from "#/components/app/theme";
import { Timestamp } from "#/components/app/time";
import { TwoFactor } from "#/components/app/two-factor";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Switch } from "#/components/ui/switch";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/account")({
  staticData: { crumb: "Account" },
  // The account belongs to the person, not to an organization; it opens in
  // the frame of the organization they had open last, so the sidebar and
  // the project switcher lead back.
  beforeLoad: ({ context }) => ({
    shellOrg: lastOrganization(context.me),
    sidebarOpen: cookie("sidebar_state") !== "false",
  }),
  loader: ({ context }) =>
    context.shellOrg
      ? Promise.all([
          context.queryClient.ensureQueryData(orgQuery(context.shellOrg)),
          context.queryClient.ensureQueryData(projectsQuery(context.shellOrg)),
        ])
      : undefined,
  head: ({ matches }) => ({ meta: [{ title: titleOf(matches) }] }),
  pendingComponent: () => <PageSkeleton template="form" />,
  component: Account,
});

function Account() {
  const { me, shellOrg, sidebarOpen } = Route.useRouteContext();
  const page = (
    <CardGuard>
      <Page>
        <>
          <AccountSettings org={shellOrg} />
        </>
      </Page>
    </CardGuard>
  );
  if (!shellOrg) return page;
  return (
    <AppShell me={me} org={shellOrg} sidebarOpen={sidebarOpen}>
      {page}
    </AppShell>
  );
}

function Profile({ name }: { name: string }) {
  const { draft, setDraft, dirty, commit } = useDraft(name);
  const rename = useAction(() => unwrap(api.PATCH("/api/v1/me", { body: { name: draft } })), {
    success: "Name saved",
    invalidates: [meQuery.queryKey],
    onSuccess: (me) => commit(me.user.name),
    inline: true,
  });
  return (
    <SettingsCard
      title="Name"
      description="How you appear in comments, acknowledgements and the audit log."
      hint="Use 100 characters at most."
      save={{ dirty: dirty && draft.trim() !== "", pending: rename.isPending, onSave: () => rename.mutate(undefined) }}
      error={rename.error}
      errorTitle="Name not saved"
    >
      <Field>
        <FieldLabel htmlFor="name" className="sr-only">
          Name
        </FieldLabel>
        <Input
          id="name"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          autoComplete="name"
          maxLength={100}
          className="max-w-sm"
        />
      </Field>
    </SettingsCard>
  );
}

const THEME_OPTIONS = [
  { value: "system", title: "System", description: "Follows your device's setting.", icon: Monitor },
  { value: "light", title: "Light", description: "Dark text on white.", icon: Sun },
  { value: "dark", title: "Dark", description: "Light text on near-black.", icon: Moon },
] satisfies { value: ThemeChoice; title: string; description: string; icon: typeof Sun }[];

function Appearance() {
  const { theme, setTheme } = useThemePreference();
  return (
    <SettingsCard
      title="Theme"
      description="The colours of the app. Your choice is kept on your account, so it follows you to every browser."
      hint="Changes apply at once."
    >
      <RadioCards
        legend="Theme"
        name="theme"
        value={theme}
        onValueChange={setTheme}
        options={THEME_OPTIONS}
        columns={3}
        hideLegend
      />
    </SettingsCard>
  );
}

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

function AccountSettings({ org }: { org?: string }) {
  const { data: me } = useSuspenseQuery(meQuery);
  const organization = me.organizations.find((o) => o.slug === org);
  const digest = useAction((weeklyDigest: boolean) => unwrap(api.PATCH("/api/v1/me", { body: { weeklyDigest } })), {
    success: (updated) => (updated.user.preferences.weeklyDigest ? "Weekly digest on" : "Weekly digest off"),
    invalidates: [meQuery.queryKey],
  });
  const resend = useAction(() => unwrap(api.POST("/api/v1/me/resend-verification")), {
    success: "Check your inbox",
  });
  return (
    <>
      <PageHeader title="Account" description={`Signed in as ${me.user.email}.`} />
      {!me.user.emailVerified && (
        <InlineAlert
          tone="warn"
          title="Email not confirmed"
          className="mb-6"
          action={
            <Button size="sm" variant="outline" onClick={() => resend.mutate(undefined)} disabled={resend.isPending}>
              Resend link
            </Button>
          }
        >
          Confirm it so alerts and password resets reach you.
        </InlineAlert>
      )}
      <Profile name={me.user.name} />
      <Appearance />
      <Password hasPassword={me.user.hasPassword} providers={me.user.providers} />
      <div id="two-factor" className="mt-6 scroll-mt-20">
        <TwoFactor hasPassword={me.user.hasPassword} />
      </div>
      <SettingsCard
        title="Email"
        description="What ferricheck sends you besides alerts."
        hint="How you are paged is below."
      >
        <Field orientation="horizontal" className="justify-between">
          <div className="flex flex-col gap-1">
            <FieldLabel htmlFor="digest">Weekly digest</FieldLabel>
            <FieldDescription>Uptime, incidents and the least reliable checks, every week.</FieldDescription>
          </div>
          <Switch
            id="digest"
            checked={me.user.preferences.weeklyDigest}
            disabled={digest.isPending}
            onCheckedChange={(on) => digest.mutate(on)}
          />
        </Field>
      </SettingsCard>
      <PagingRules />
      <PushBrowsers />
      <MyOnCall />
      <Sessions />
      {organization && <LeaveOrganization org={organization.slug} name={organization.name} />}
    </>
  );
}
