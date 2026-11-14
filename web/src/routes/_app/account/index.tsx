import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { Clock3, Clock9, Globe, MapPin, Monitor, Moon, Sun } from "lucide-react";
import { useEffect, useState } from "react";
import { api, unwrap } from "#/api/client";
import { meQuery } from "#/api/queries";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader } from "#/components/app/page";
import { LeaveOrganization } from "#/components/app/project-lifecycle";
import { RadioCards } from "#/components/app/radio-cards";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { useThemePreference } from "#/components/app/theme";
import type { ThemeChoice } from "#/components/app/theme";
import { useAction } from "#/hooks/use-action";
import { clockPreference, saveClockPreference } from "#/lib/clock";
import type { ClockPreference } from "#/lib/clock";
import { localTimeZone } from "#/lib/time-zone";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

export const Route = createFileRoute("/_app/account/")({
  staticData: { crumb: "Profile" },
  component: ProfilePage,
});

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

/** The clock times are read on, kept in this browser so the server renders them the same way. */
function Time() {
  const [preference, setPreference] = useState(clockPreference);
  const [zone, setZone] = useState<string>();
  useEffect(() => setZone(localTimeZone()), []);
  const change = (next: Partial<ClockPreference>) => {
    const saved = { ...preference, ...next };
    saveClockPreference(saved);
    setPreference(saved);
  };
  return (
    <SettingsCard
      title="Time"
      description="The zone and clock every time in the app is shown on, its charts included. Kept in this browser."
      hint="Changes apply at once."
    >
      <RadioCards
        legend="Time zone"
        name="clock-zone"
        value={preference.zone}
        onValueChange={(value) => change({ zone: value })}
        options={[
          {
            value: "local",
            title: "Your time zone",
            description: zone ? `${zone}, where this browser is.` : "Where this browser is.",
            icon: MapPin,
          },
          { value: "utc", title: "UTC", description: "One clock for everyone, as logs and runners keep.", icon: Globe },
        ]}
        columns={2}
      />
      <RadioCards
        legend="Clock"
        name="clock-hours"
        value={preference.hours}
        onValueChange={(value) => change({ hours: value })}
        options={[
          { value: "12", title: "12-hour", description: "1:35 PM", icon: Clock3 },
          { value: "24", title: "24-hour", description: "13:35", icon: Clock9 },
        ]}
        columns={2}
      />
    </SettingsCard>
  );
}

function ProfilePage() {
  const { shellOrg } = Route.useRouteContext();
  const { data: me } = useSuspenseQuery(meQuery);
  const organization = me.organizations.find((o) => o.slug === shellOrg);
  const digest = useAction((weeklyDigest: boolean) => unwrap(api.PATCH("/api/v1/me", { body: { weeklyDigest } })), {
    success: (updated) => (updated.user.preferences.weeklyDigest ? "Weekly digest on" : "Weekly digest off"),
    invalidates: [meQuery.queryKey],
  });
  const resend = useAction(() => unwrap(api.POST("/api/v1/me/resend-verification")), {
    success: "Check your inbox",
  });
  return (
    <>
      <PageHeader title="Profile" description={`Signed in as ${me.user.email}.`} />
      {!me.user.emailVerified && (
        <InlineAlert
          tone="warn"
          title="Email not confirmed"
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
      <Time />
      <SettingsCard
        title="Email"
        description="What ferricheck sends you besides alerts."
        hint={
          <>
            How you are paged is under{" "}
            <Link to="/account/paging" className="text-link hover:underline">
              Paging
            </Link>
            .
          </>
        }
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
      {organization && <LeaveOrganization org={organization.slug} name={organization.name} />}
    </>
  );
}
