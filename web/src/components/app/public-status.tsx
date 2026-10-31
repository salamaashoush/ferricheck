import { Link } from "@tanstack/react-router";
import { SubscribeDialog } from "#/components/app/subscribe";
import type { ReactNode } from "react";
import { CircleAlert, CircleCheck, TriangleAlert, Wrench } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import type { Schemas } from "#/api/client";
import { Logo } from "#/components/app/brand";
import { Hydrated } from "#/components/app/hydrated";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { TimeZone, Timestamp } from "#/components/app/time";
import { cn } from "cn";

export type PublicReport = Schemas["PublicReport"];
type Status = Schemas["ComponentStatus"];

/** How the page looks: its logo, the colour of its buttons, the clock its times follow. */
export type PageLook = Pick<Schemas["PublicStatus"], "logoUrl" | "accent" | "timezone">;

/** The one column every public page sits in: no app chrome, the page's title over its content, the footer under it. */
export function PublicFrame({
  slug,
  title,
  description,
  preview,
  generatedAt,
  subscriptions,
  look,
  children,
}: {
  slug: string;
  title: string;
  description?: string;
  preview: boolean;
  generatedAt?: string;
  /** What readers may subscribe with; the Subscribe button shows when any is on. */
  subscriptions?: Schemas["PublicSubscriptions"];
  look?: PageLook;
  children: ReactNode;
}) {
  const canSubscribe = subscriptions && (subscriptions.email || subscriptions.webhook || subscriptions.feeds);
  const search = preview ? { preview: true } : {};
  // On the root rather than this element, so dialogs portalled out of it
  // take the accent too. The API stores only #rrggbb, dark enough for white
  // text, so it cannot break out of the rule.
  const accent = look?.accent
    ? `:root{--primary:${look.accent};--primary-foreground:#ffffff;--ring:${look.accent}}`
    : undefined;
  const logo = look?.logoUrl && (preview ? `${look.logoUrl}&preview=true` : look.logoUrl);
  return (
    <TimeZone.Provider value={look?.timezone}>
      {accent && <style>{accent}</style>}
      <div className="min-h-svh bg-background">
        <div className="mx-auto flex max-w-[720px] flex-col px-4 py-12 md:py-16">
          {preview && (
            <p role="note" className="mb-6 rounded-lg bg-info-subtle px-4 py-3 text-info-foreground">
              A preview for your organization. This page is not published, so nobody else can see it.
            </p>
          )}
          <header className="flex items-start justify-between gap-4">
            <div className="min-w-0">
              {logo && <img src={logo} alt="" className="mb-4 h-8 w-auto max-w-60 object-contain object-left" />}
              <h1 className="type-stat">
                <Link to="/status/$slug" params={{ slug }} search={search} className="hover:underline">
                  {title}
                </Link>
              </h1>
              {description && <p className="mt-1 type-prose text-muted-foreground">{description}</p>}
            </div>
            {canSubscribe && <SubscribeDialog slug={slug} subscriptions={subscriptions} preview={preview} />}
            <Hydrated />
          </header>
          {children}
          <footer className="mt-12 flex flex-wrap items-center justify-center gap-x-4 gap-y-2 type-meta text-faint">
            <Link to="/status/$slug/history" params={{ slug }} search={search} className="hover:text-foreground">
              Incident history
            </Link>
            <span className="flex items-center gap-2">
              <Logo className="size-4 grayscale" />
              <span>
                Monitored by ferricheck
                {generatedAt && (
                  <>
                    , updated <Timestamp iso={generatedAt} />
                  </>
                )}
              </span>
            </span>
          </footer>
        </div>
      </div>
    </TimeZone.Provider>
  );
}

const BANNER: Record<Status, { icon: LucideIcon; text: string; className: string }> = {
  operational: { icon: CircleCheck, text: "All systems operational", className: "bg-ok-subtle text-ok-foreground" },
  degraded: {
    icon: TriangleAlert,
    text: "Some systems are degraded",
    className: "bg-warn-subtle text-warn-foreground",
  },
  partial_outage: { icon: TriangleAlert, text: "Partial outage", className: "bg-warn-subtle text-warn-foreground" },
  major_outage: { icon: CircleAlert, text: "Major outage", className: "bg-bad-subtle text-bad-foreground" },
  maintenance: { icon: Wrench, text: "Under maintenance", className: "bg-info-subtle text-info-foreground" },
};

const VERB: Partial<Record<Status, string>> = {
  major_outage: "down",
  partial_outage: "partly down",
  degraded: "degraded",
  maintenance: "under maintenance",
};

/** "Card payments is down", "Search and Cart are degraded", "4 systems are down": the banner names what is wrong. */
function headline(status: Status, components: { name: string; status: Status }[]): string | undefined {
  const verb = VERB[status];
  if (!verb) return undefined;
  const names = components.filter((component) => component.status === status).map((component) => component.name);
  if (names.length === 0) return undefined;
  if (names.length === 1) return `${names[0]} is ${verb}`;
  if (names.length === 2) return `${names[0]} and ${names[1]} are ${verb}`;
  return `${names.length} systems are ${verb}`;
}

export function StatusBanner({
  status,
  components,
}: {
  status: Status;
  components: { name: string; status: Status }[];
}) {
  const banner = BANNER[status];
  return (
    <div
      role="status"
      className={cn("mt-6 flex items-center gap-3 rounded-lg px-4 py-3 font-medium", banner.className)}
    >
      <banner.icon className="size-5 shrink-0" aria-hidden />
      {headline(status, components) ?? banner.text}
    </div>
  );
}

/** A report open now: its title, state, what it affects, and its latest update; the permalink has the rest. */
export function ReportCard({ report, slug, preview }: { report: PublicReport; slug: string; preview: boolean }) {
  const [latest, ...earlier] = report.updates;
  const maintenance = report.kind === "maintenance";
  return (
    <article
      aria-label={report.title}
      className={cn(
        "mt-4 rounded-lg border border-l-[3px] bg-card px-4 py-3",
        maintenance
          ? "border-l-info"
          : report.components.some((c) => c.impact === "major_outage")
            ? "border-l-bad"
            : "border-l-warn",
      )}
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
        <span className="type-label text-faint">{maintenance ? "Maintenance" : "Incident"}</span>
        <StatusBadge status={report.state} />
      </div>
      <h2 className="mt-1 type-heading">
        <Link
          to="/status/$slug/incidents/$reportId"
          params={{ slug, reportId: report.id }}
          search={preview ? { preview: true } : {}}
          className="hover:underline"
        >
          {report.title}
        </Link>
      </h2>
      {maintenance && report.startsAt && report.endsAt && (
        <p className="type-meta text-muted-foreground">
          <Timestamp iso={report.startsAt} absolute /> to <Timestamp iso={report.endsAt} absolute />
        </p>
      )}
      {report.components.length > 0 ? (
        <p className="type-meta text-muted-foreground">
          Affects{" "}
          {report.components.map((c, index) => (
            <span key={c.name}>
              {index > 0 && ", "}
              {c.name} ({statusLabel(c.impact).toLowerCase()})
            </span>
          ))}
        </p>
      ) : (
        report.affected.length > 0 && (
          <p className="type-meta text-muted-foreground">Affects {report.affected.join(", ")}</p>
        )
      )}
      {latest && (
        <div className="mt-2">
          <p className="type-prose whitespace-pre-wrap">{latest.message}</p>
          <p className="mt-1 type-meta text-faint">
            {statusLabel(latest.state)}, <Timestamp iso={latest.createdAt} />
            {earlier.length > 0 && (
              <>
                {" · "}
                <Link
                  to="/status/$slug/incidents/$reportId"
                  params={{ slug, reportId: report.id }}
                  search={preview ? { preview: true } : {}}
                  className="text-link hover:underline"
                >
                  {earlier.length} earlier {earlier.length === 1 ? "update" : "updates"}
                </Link>
              </>
            )}
          </p>
        </div>
      )}
    </article>
  );
}

/** A closed report as a line in a list: when, what, and how it ended. */
export function PastReport({ report, slug, preview }: { report: PublicReport; slug: string; preview: boolean }) {
  const last = report.updates[0];
  return (
    <li className="flex flex-col gap-0.5 px-4 py-3">
      <Link
        to="/status/$slug/incidents/$reportId"
        params={{ slug, reportId: report.id }}
        search={preview ? { preview: true } : {}}
        className="font-medium hover:underline"
      >
        {report.title}
      </Link>
      {last && <p className="type-prose text-muted-foreground">{last.message}</p>}
      <p className="type-meta text-faint">
        {statusLabel(report.state)}
        {report.resolvedAt && (
          <>
            {" "}
            <Timestamp iso={report.resolvedAt} absolute />
          </>
        )}
        {report.affected.length > 0 && ` · ${report.affected.join(", ")}`}
      </p>
    </li>
  );
}
