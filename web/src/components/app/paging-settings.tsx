import { shiftTime } from "#/lib/format";
import { Link } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { BellRing, CalendarDays, Phone, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { myPagingQuery, myShiftsQuery } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { DataTable, Truncate } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { InlineAlert } from "#/components/app/inline-alert";
import { SettingsCard, useDraft } from "#/components/app/settings";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Badge } from "#/components/ui/badge";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

type Rule = Schemas["Rule"];

const METHODS = ["email", "push", "sms", "voice"] as const;
type Method = (typeof METHODS)[number];

/** One urgency's ways as the card edits them: minutes after the page, or off. */
type Ways = Record<Method, string>;
type Draft = { urgent: Ways; notUrgent: Ways };

const DELAYS = [
  { value: "off", label: "Off" },
  { value: "0", label: "At once" },
  { value: "2", label: "After 2 minutes" },
  { value: "5", label: "After 5 minutes" },
  { value: "10", label: "After 10 minutes" },
  { value: "15", label: "After 15 minutes" },
  { value: "30", label: "After 30 minutes" },
  { value: "60", label: "After an hour" },
];

function waysOf(rules: Rule[]): Ways {
  const at = (method: string) => {
    const rule = rules.find((r) => r.method === method);
    return rule ? String(rule.afterMinutes) : "off";
  };
  return { email: at("email"), push: at("push"), sms: at("sms"), voice: at("voice") };
}

function rulesOf(ways: Ways): Rule[] {
  return METHODS.filter((method) => ways[method] !== "off").map((method) => ({
    method,
    afterMinutes: Number(ways[method]),
  }));
}

function DelaySelect({
  label,
  value,
  onChange,
  disabled,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  disabled?: boolean;
}) {
  const options = DELAYS.some((d) => d.value === value)
    ? DELAYS
    : [...DELAYS, { value, label: `After ${value} minutes` }];
  return (
    <Select value={value} onValueChange={onChange} disabled={disabled}>
      <SelectTrigger aria-label={label} className="w-48">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {options.map((option) => (
          <SelectItem key={option.value} value={option.value}>
            {option.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

/**
 * How the person is reached when an escalation policy or a schedule pages
 * them: by email, push and, where the server pages by phone, text and
 * call, each at once or after a while, apart for urgent and not urgent
 * incidents.
 */
export function PagingRules() {
  const paging = useQuery(myPagingQuery);
  const saved: Draft | undefined = paging.data && {
    urgent: waysOf(paging.data.rules.urgent),
    notUrgent: waysOf(paging.data.rules.notUrgent),
  };
  const { draft, setDraft, dirty, commit } = useDraft<Draft>(
    saved ?? {
      urgent: { email: "0", push: "off", sms: "off", voice: "off" },
      notUrgent: { email: "0", push: "off", sms: "off", voice: "off" },
    },
  );
  const save = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/me/paging/rules", {
          body: { urgent: rulesOf(draft.urgent), notUrgent: rulesOf(draft.notUrgent) },
        }),
      ),
    {
      success: "Paging saved",
      invalidates: [myPagingQuery.queryKey],
      onSuccess: (next) => commit({ urgent: waysOf(next.rules.urgent), notUrgent: waysOf(next.rules.notUrgent) }),
      inline: true,
    },
  );
  const browsers = paging.data?.browsers.length ?? 0;
  const phone = paging.data?.phone?.verified === true;
  const way = (key: keyof Draft, title: string, method: Method, label: string, usable: boolean) => (
    <Field orientation="horizontal" className="justify-between gap-4">
      <FieldLabel className="w-28">{label}</FieldLabel>
      <DelaySelect
        label={`${title}: ${label.toLowerCase()}`}
        value={draft[key][method]}
        onChange={(value) => setDraft({ ...draft, [key]: { ...draft[key], [method]: value } })}
        disabled={!paging.data || (!usable && draft[key][method] === "off")}
      />
    </Field>
  );
  const row = (key: keyof Draft, title: string, description: string) => (
    <div className="flex flex-col gap-3 border-b py-4 first:pt-0 last:border-b-0 last:pb-0 @xl:flex-row @xl:items-start">
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="type-body font-medium">{title}</span>
        <span className="type-meta text-muted-foreground">{description}</span>
      </div>
      <div className="flex flex-col gap-2">
        {way(key, title, "email", "Email", true)}
        {way(key, title, "push", "Push", browsers > 0)}
        {paging.data?.phonePaging && way(key, title, "sms", "Text", phone && !paging.data.phone?.optedOut)}
        {paging.data?.phonePaging && way(key, title, "voice", "Call", phone)}
      </div>
    </div>
  );
  return (
    <SettingsCard
      id="paging"
      title="How you are paged"
      description={
        paging.data
          ? `When an escalation policy pages you, or a schedule while you are on call. Email goes to ${paging.data.email}.`
          : "When an escalation policy pages you, or a schedule while you are on call."
      }
      hint={
        browsers === 0
          ? "Turn push on in a browser below to be paged there."
          : paging.data?.phonePaging && !phone
            ? "Verify a phone number below to be texted and called."
            : "Acknowledging stops the pages still waiting on their delay."
      }
      save={{ dirty, pending: save.isPending, onSave: () => save.mutate(undefined) }}
      error={save.error}
      errorTitle="Paging not saved"
    >
      <div className="flex flex-col">
        {row("urgent", "Urgent", "Critical and major incidents.")}
        {row("notUrgent", "Not urgent", "Minor incidents.")}
      </div>
    </SettingsCard>
  );
}

function decodeKey(base64: string): Uint8Array<ArrayBuffer> {
  const padded = (base64 + "=".repeat((4 - (base64.length % 4)) % 4)).replace(/-/g, "+").replace(/_/g, "/");
  const raw = atob(padded);
  const bytes = new Uint8Array(new ArrayBuffer(raw.length));
  for (let i = 0; i < raw.length; i += 1) bytes[i] = raw.charCodeAt(i);
  return bytes;
}

/** "Firefox on macOS", from what the browser says of itself. */
function browserLabel(): string {
  const agent = navigator.userAgent;
  const browser = /Edg\//.test(agent)
    ? "Edge"
    : /Firefox\//.test(agent)
      ? "Firefox"
      : /Chrome\//.test(agent)
        ? "Chrome"
        : /Safari\//.test(agent)
          ? "Safari"
          : "A browser";
  const system = /iPhone|iPad/.test(agent)
    ? "iOS"
    : /Android/.test(agent)
      ? "Android"
      : /Mac OS X/.test(agent)
        ? "macOS"
        : /Windows/.test(agent)
          ? "Windows"
          : /Linux/.test(agent)
            ? "Linux"
            : "";
  return system ? `${browser} on ${system}` : browser;
}

/** The browsers push reaches, turning it on in this one, and a test page. */
export function PushBrowsers() {
  const paging = useQuery(myPagingQuery);
  const [supported, setSupported] = useState<boolean>();
  const [denied, setDenied] = useState(false);
  useEffect(() => {
    setSupported("serviceWorker" in navigator && "PushManager" in window && "Notification" in window);
    if ("Notification" in window) setDenied(Notification.permission === "denied");
  }, []);
  const enable = useAction(
    async () => {
      const key = paging.data?.pushKey;
      if (!key) throw new Error("The server's push key has not loaded yet.");
      const registration = await navigator.serviceWorker.register("/sw.js");
      await navigator.serviceWorker.ready;
      const subscription = await registration.pushManager
        .subscribe({ userVisibleOnly: true, applicationServerKey: decodeKey(key) })
        .catch((cause: unknown) => {
          setDenied(Notification.permission === "denied");
          throw cause instanceof Error && Notification.permission === "denied"
            ? new Error("Notifications are blocked for this site. Allow them in the browser's site settings.")
            : cause;
        });
      const json = subscription.toJSON();
      return unwrap(
        api.POST("/api/v1/me/paging/browsers", {
          body: {
            endpoint: json.endpoint ?? subscription.endpoint,
            keys: { p256dh: json.keys?.p256dh ?? "", auth: json.keys?.auth ?? "" },
            label: browserLabel(),
          },
        }),
      );
    },
    { success: "Push is on in this browser", invalidates: [myPagingQuery.queryKey], inline: true },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/me/paging/browsers/{id}", { params: { path: { id } } })),
    { success: "Push is off in that browser", invalidates: [myPagingQuery.queryKey] },
  );
  const test = useAction(() => unwrap(api.POST("/api/v1/me/paging/test")), {
    success: (result) =>
      result.failed.length === 0
        ? `Test page pushed to ${result.delivered === 1 ? "your browser" : `${result.delivered} browsers`}`
        : `Pushed to ${result.delivered}; not to ${result.failed.join("; ")}`,
    invalidates: [myPagingQuery.queryKey],
  });
  const browsers = paging.data?.browsers ?? [];
  return (
    <SettingsCard
      id="push"
      title="Push"
      description="Pages appear as a notification in each browser you turn push on in, even with ferricheck closed."
      headerActions={
        browsers.length > 0 && (
          <Button variant="outline" size="sm" disabled={test.isPending} onClick={() => test.mutate(undefined)}>
            <BellRing /> Send test page
          </Button>
        )
      }
      actions={
        supported && (
          <Button
            size="sm"
            disabled={enable.isPending || denied || !paging.data}
            onClick={() => enable.mutate(undefined)}
          >
            Turn on in this browser
          </Button>
        )
      }
      hint={
        supported === false
          ? "This browser cannot take push notifications."
          : denied
            ? "Notifications are blocked for this site. Allow them in the browser's site settings, then turn push on."
            : "The browser asks first whether ferricheck may notify you."
      }
      error={enable.error}
      errorTitle="Push not turned on"
      list={
        <DataTable
          bare
          label="Browsers"
          rows={paging.data?.browsers}
          empty={<EmptyState icon={BellRing} title="No browser has push on" />}
          loading={paging.isPending}
          error={paging.error}
          rowKey={(browser) => browser.id}
          columns={[
            {
              id: "label",
              header: "Browser",
              grow: true,
              cell: (browser) => <Truncate>{browser.label || "A browser"}</Truncate>,
            },
            {
              id: "added",
              header: "Turned on",
              width: "w-36",
              hideBelow: "sm",
              cell: (browser) => <Timestamp iso={browser.createdAt} className="text-muted-foreground" />,
            },
            {
              id: "used",
              header: "Last page",
              width: "w-36",
              hideBelow: "md",
              cell: (browser) =>
                browser.lastUsedAt ? (
                  <Timestamp iso={browser.lastUsedAt} className="text-muted-foreground" />
                ) : (
                  <span className="text-faint">Never</span>
                ),
            },
            {
              id: "action",
              header: <span className="sr-only">Turn off</span>,
              align: "end",
              cell: (browser) => (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => remove.mutate(browser.id)}
                  aria-label={`Turn push off in ${browser.label || "this browser"}`}
                >
                  <Trash2 /> Turn off
                </Button>
              ),
            },
          ]}
        />
      }
    />
  );
}

/**
 * The number texts and calls page, proved by a code texted to it. Shown
 * only where the server pages by phone.
 */
export function PhoneNumber() {
  const paging = useQuery(myPagingQuery);
  const phone = paging.data?.phone;
  const [number, setNumber] = useState("");
  const [code, setCode] = useState("");
  const send = useAction(
    () => unwrap(api.PUT("/api/v1/me/paging/phone", { body: { number: number.trim() || (phone?.number ?? "") } })),
    {
      success: (next) =>
        next.phone?.verified ? "Number saved" : `Code texted to ${next.phone?.number ?? "the number"}`,
      invalidates: [myPagingQuery.queryKey],
      onSuccess: () => setNumber(""),
      inline: true,
    },
  );
  const verify = useAction(() => unwrap(api.POST("/api/v1/me/paging/phone/verify", { body: { code: code.trim() } })), {
    success: "Number verified",
    invalidates: [myPagingQuery.queryKey],
    onSuccess: () => setCode(""),
    inline: true,
  });
  const remove = useAction(() => unwrap(api.DELETE("/api/v1/me/paging/phone")), {
    success: "Number removed",
    invalidates: [myPagingQuery.queryKey],
  });
  if (!paging.data?.phonePaging) return null;
  return (
    <SettingsCard
      id="phone"
      title="Texts and calls"
      description="Pages are texted and called to this number. Reply to a text with its code, or press 1 in a call, to acknowledge."
      headerActions={
        phone && (
          <Button variant="ghost" size="sm" disabled={remove.isPending} onClick={() => remove.mutate(undefined)}>
            <Trash2 /> Remove number
          </Button>
        )
      }
      hint={
        phone?.optedOut
          ? "This number texted STOP, so it is called but not texted. Text START to it to be texted again."
          : "Standard message and call rates from your carrier may apply."
      }
      error={send.error ?? verify.error ?? remove.error}
      errorTitle="Number not saved"
    >
      <div className="flex flex-col gap-4">
        {phone && (
          <div className="flex items-center gap-2">
            <Phone className="size-4 text-muted-foreground" aria-hidden />
            <span className="font-mono type-body">{phone.number}</span>
            <Badge variant={phone.verified ? "secondary" : "outline"}>
              {phone.verified ? "Verified" : "Not verified"}
            </Badge>
          </div>
        )}
        {phone && !phone.verified && (
          <form
            className="flex flex-col gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              verify.mutate(undefined);
            }}
          >
            <Field>
              <FieldLabel htmlFor="phone-code">Code</FieldLabel>
              <div className="flex gap-2">
                <Input
                  id="phone-code"
                  inputMode="numeric"
                  autoComplete="one-time-code"
                  value={code}
                  onChange={(event) => setCode(event.target.value)}
                  className="w-40 font-mono"
                />
                <Button type="submit" size="sm" disabled={verify.isPending || code.trim().length === 0}>
                  Verify
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={send.isPending}
                  onClick={() => send.mutate(undefined)}
                >
                  Text a new code
                </Button>
              </div>
              <FieldDescription>The code texted to {phone.number}, good for ten minutes.</FieldDescription>
            </Field>
          </form>
        )}
        <form
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            send.mutate(undefined);
          }}
        >
          <Field>
            <FieldLabel htmlFor="phone-number">{phone ? "Change number" : "Phone number"}</FieldLabel>
            <div className="flex gap-2">
              <Input
                id="phone-number"
                type="tel"
                autoComplete="tel"
                placeholder="+1 555 010 0000"
                value={number}
                onChange={(event) => setNumber(event.target.value)}
                className="w-56 font-mono"
              />
              <Button type="submit" size="sm" disabled={send.isPending || number.trim().length === 0}>
                Text me a code
              </Button>
            </div>
            <FieldDescription>In international form: + and the country code, then the number.</FieldDescription>
          </Field>
        </form>
      </div>
    </SettingsCard>
  );
}

/** The person's own shifts over the next 30 days, and a calendar feed of them. */
export function MyOnCall() {
  const shifts = useQuery(myShiftsQuery);
  const [feed, setFeed] = useState<string>();
  const subscribe = useAction(() => unwrap(api.POST("/api/v1/me/calendar-token")), {
    onSuccess: (made) => setFeed(made.url),
    inline: true,
  });
  return (
    <SettingsCard
      id="on-call"
      title="Your on-call shifts"
      description="When you are on call in the next 30 days, in every organization."
      actions={
        <Button variant="outline" size="sm" disabled={subscribe.isPending} onClick={() => subscribe.mutate(undefined)}>
          <CalendarDays /> {feed ? "Make a new calendar link" : "Subscribe in a calendar"}
        </Button>
      }
      hint="A new calendar link stops the old one."
      error={subscribe.error}
      errorTitle="Calendar link not made"
      list={
        <DataTable
          bare
          label="Your shifts"
          rows={shifts.data}
          loading={shifts.isPending}
          error={shifts.error}
          rowKey={(shift) => `${shift.scheduleId}-${shift.startsAt}`}
          columns={[
            {
              id: "schedule",
              header: "Schedule",
              grow: true,
              cell: (shift) => (
                <Link
                  to="/$org/alerts/on-call/$scheduleId"
                  params={{ org: shift.orgSlug, scheduleId: shift.scheduleId }}
                  className="text-link hover:underline"
                >
                  {shift.scheduleName}
                </Link>
              ),
            },
            {
              id: "from",
              header: "From",
              width: "w-48",
              cell: (shift) => <span className="tabular-nums">{shiftTime(shift.startsAt)}</span>,
            },
            {
              id: "to",
              header: "Until",
              width: "w-48",
              hideBelow: "sm",
              cell: (shift) => <span className="tabular-nums">{shiftTime(shift.endsAt)}</span>,
            },
          ]}
          empty={<EmptyState icon={CalendarDays} title="No shifts in the next 30 days" />}
        />
      }
    >
      {feed && (
        <InlineAlert tone="info" title="Your calendar link">
          <Field>
            <FieldLabel htmlFor="calendar-feed" className="sr-only">
              Calendar link
            </FieldLabel>
            <div className="flex gap-2">
              <Input id="calendar-feed" readOnly value={feed} className="font-mono type-meta" />
              <CopyButton value={feed} label="Copy calendar link" />
            </div>
            <FieldDescription>
              Add it to your calendar app as a subscription. It is shown once; anyone with it sees your shifts.
            </FieldDescription>
          </Field>
        </InlineAlert>
      )}
    </SettingsCard>
  );
}
