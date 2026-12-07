import { ArrowUpRight, Check, Download, FileCode, X } from "lucide-react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { Panel } from "#/components/app/page";
import { size } from "#/components/app/run/common";
import { ScoreRing, lighthouseScoreLabel, lighthouseScoreTone } from "#/components/app/run/performance";
import type { ScoreTone } from "#/components/app/run/performance";
import { StatStrip } from "#/components/app/stat";
import type { StatItem } from "#/components/app/stat";
import { TEXT } from "#/components/app/status";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { ms } from "#/lib/format";

type AuditSummary = Schemas["AuditSummary"];
type AuditCategory = Schemas["AuditCategory"];

export type ReportArtifact = {
  name: string;
  href: string;
  size?: number;
  expired?: boolean;
};

const SCORE_CARDS: { key: keyof NonNullable<AuditSummary["scores"]>; label: string }[] = [
  { key: "performance", label: "Performance" },
  { key: "accessibility", label: "Accessibility" },
  { key: "bestPractices", label: "Best practices" },
  { key: "seo", label: "SEO" },
  { key: "security", label: "Security" },
];

const CATEGORY_LABEL: Record<AuditCategory, string> = {
  performance: "Performance",
  accessibility: "Accessibility",
  best_practices: "Best practices",
  seo: "SEO",
  security: "Security",
};

const VITAL_RATING: Record<string, [number, number]> = {
  lcpMs: [2500, 4000],
  fcpMs: [1800, 3000],
  cls: [0.1, 0.25],
  tbtMs: [200, 600],
  ttfbMs: [800, 1800],
  speedIndexMs: [3400, 5800],
  ttiMs: [3800, 7300],
};

const RATING_TEXT: Record<ScoreTone, string> = {
  ok: "good",
  warn: "needs improvement",
  bad: "poor",
};

function rateVital(key: string, value: number | null | undefined): ScoreTone | undefined {
  const bounds = VITAL_RATING[key];
  if (value == null || !bounds) return undefined;
  if (value <= bounds[0]) return "ok";
  if (value <= bounds[1]) return "warn";
  return "bad";
}

function safeHttpUrl(raw: string | null | undefined): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!/^https?:\/\//i.test(trimmed)) return null;
  try {
    const parsed = new URL(trimmed);
    return parsed.protocol === "https:" || parsed.protocol === "http:" ? parsed.href : null;
  } catch {
    return null;
  }
}

export function AuditReportLinks({ artifacts }: { artifacts?: ReportArtifact[] }) {
  const reports = (artifacts ?? []).filter((a) => !a.expired);
  if (reports.length === 0) return null;
  return (
    <div className="flex flex-wrap items-center gap-2">
      {reports.map((artifact) => {
        const isHtml = artifact.name.endsWith(".html");
        return (
          <Button key={artifact.name} variant="outline" size="sm" asChild>
            <a
              href={artifact.href}
              target={isHtml ? "_blank" : undefined}
              rel={isHtml ? "noreferrer" : undefined}
              download={isHtml ? undefined : true}
            >
              {isHtml ? <ArrowUpRight /> : <Download />}
              <span>{artifact.name}</span>
              {artifact.size != null && (
                <span className="type-meta text-faint tabular-nums">{size(artifact.size)}</span>
              )}
            </a>
          </Button>
        );
      })}
    </div>
  );
}

/** Rich run detail panel for unified Lighthouse + security-header audit checks. */
export function AuditRunPanel({ audit, artifacts }: { audit: AuditSummary; artifacts?: ReportArtifact[] }) {
  const scores = audit.scores ?? {};
  const vitals = audit.vitals ?? {};
  const securityHeaders = audit.securityHeaders ?? [];
  const topFailures = audit.topFailures ?? [];

  const vitalStat = (key: string, label: string, raw: number | null | undefined, formatted: string): StatItem => {
    const tone = rateVital(key, raw);
    return {
      label,
      value: formatted,
      tone: tone === "ok" ? undefined : tone,
      sub: tone ? RATING_TEXT[tone] : "",
    };
  };

  const vitalItems: StatItem[] = [];
  if (vitals.lcpMs != null) vitalItems.push(vitalStat("lcpMs", "LCP", vitals.lcpMs, ms(vitals.lcpMs)));
  if (vitals.fcpMs != null) vitalItems.push(vitalStat("fcpMs", "FCP", vitals.fcpMs, ms(vitals.fcpMs)));
  if (vitals.cls != null) vitalItems.push(vitalStat("cls", "CLS", vitals.cls, vitals.cls.toFixed(3)));
  if (vitals.tbtMs != null) vitalItems.push(vitalStat("tbtMs", "TBT", vitals.tbtMs, ms(vitals.tbtMs)));
  if (vitals.ttfbMs != null) vitalItems.push(vitalStat("ttfbMs", "TTFB", vitals.ttfbMs, ms(vitals.ttfbMs)));
  if (vitals.speedIndexMs != null)
    vitalItems.push(vitalStat("speedIndexMs", "Speed Index", vitals.speedIndexMs, ms(vitals.speedIndexMs)));
  if (vitals.ttiMs != null) vitalItems.push(vitalStat("ttiMs", "TTI", vitals.ttiMs, ms(vitals.ttiMs)));

  const a11yItems: StatItem[] = audit.a11yCounts
    ? [
        {
          label: "Critical a11y",
          value: String(audit.a11yCounts.critical),
          tone: audit.a11yCounts.critical > 0 ? "bad" : undefined,
        },
        {
          label: "Serious a11y",
          value: String(audit.a11yCounts.serious),
          tone: audit.a11yCounts.serious > 0 ? "bad" : undefined,
        },
        {
          label: "Moderate a11y",
          value: String(audit.a11yCounts.moderate),
          tone: audit.a11yCounts.moderate > 0 ? "warn" : undefined,
        },
        {
          label: "Minor a11y",
          value: String(audit.a11yCounts.minor),
        },
      ]
    : [];

  const passedHeaders = securityHeaders.filter((h) => h.passed).length;

  return (
    <div className="flex flex-col gap-4">
      <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-5">
        {SCORE_CARDS.map((card) => {
          const score = scores[card.key];
          return (
            <Panel key={card.key} className="flex items-center gap-3 px-3.5 py-3">
              {score != null ? (
                <ScoreRing score={score} label={card.label} size="sm" />
              ) : (
                <div className="flex size-10 shrink-0 items-center justify-center rounded-full border bg-sunken type-meta text-faint">
                  —
                </div>
              )}
              <div className="min-w-0">
                <div className="truncate font-medium">{card.label}</div>
                <div
                  className={cn("truncate type-meta", score != null ? TEXT[lighthouseScoreTone(score)] : "text-faint")}
                >
                  {score != null ? lighthouseScoreLabel(score) : "Not scored"}
                </div>
              </div>
            </Panel>
          );
        })}
      </div>

      {vitalItems.length > 0 && <StatStrip items={vitalItems} />}
      {a11yItems.length > 0 && <StatStrip items={a11yItems} />}

      {securityHeaders.length > 0 && (
        <Panel className="overflow-hidden">
          <div className="flex items-center justify-between gap-2 border-b bg-sunken px-4 py-2.5">
            <h3 className="type-label text-muted-foreground">Security headers</h3>
            <span className="type-meta text-faint tabular-nums">
              {passedHeaders} of {securityHeaders.length} passed
            </span>
          </div>
          <ul className="divide-y">
            {securityHeaders.map((verdict) => (
              <li key={verdict.id} className="flex items-start gap-2.5 px-4 py-2.5">
                {verdict.passed ? (
                  <Check aria-label="Passed" className="mt-0.5 size-4 shrink-0 text-ok-foreground" />
                ) : (
                  <X aria-label="Failed" className="mt-0.5 size-4 shrink-0 text-bad-foreground" />
                )}
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-mono type-meta font-medium">{verdict.header}</span>
                    <span className="text-muted-foreground">{verdict.title}</span>
                    <span className="font-mono type-meta text-faint">{verdict.id}</span>
                  </div>
                  {verdict.explanation && (
                    <p className="mt-0.5 type-meta text-muted-foreground">{verdict.explanation}</p>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </Panel>
      )}

      {topFailures.length > 0 && (
        <Panel className="overflow-hidden">
          <div className="flex items-center justify-between gap-2 border-b bg-sunken px-4 py-2.5">
            <h3 className="type-label text-muted-foreground">Top failing audits</h3>
            <span className="type-meta text-faint tabular-nums">{topFailures.length}</span>
          </div>
          <ul className="divide-y">
            {topFailures.map((failure) => {
              const helpHref = safeHttpUrl(failure.helpUrl);
              return (
                <li key={`${failure.category}-${failure.id}`} className="flex items-start gap-2.5 px-4 py-3">
                  <X aria-label="Failed" className="mt-0.5 size-4 shrink-0 text-bad-foreground" />
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium">{failure.title}</span>
                      <Badge variant="outline" className="type-meta font-normal">
                        {CATEGORY_LABEL[failure.category] ?? failure.category}
                      </Badge>
                      {failure.itemCount != null && failure.itemCount > 0 && (
                        <span className="type-meta text-faint tabular-nums">
                          {failure.itemCount} {failure.itemCount === 1 ? "item" : "items"}
                        </span>
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5">
                      <span className="font-mono type-meta text-faint">{failure.id}</span>
                      {helpHref && (
                        <a
                          href={helpHref}
                          target="_blank"
                          rel="noreferrer"
                          className="inline-flex items-center gap-1 type-meta text-link hover:underline"
                        >
                          Documentation <ArrowUpRight className="size-3.5" />
                        </a>
                      )}
                    </div>
                    {failure.explanation && <p className="mt-1 text-muted-foreground">{failure.explanation}</p>}
                  </div>
                </li>
              );
            })}
          </ul>
        </Panel>
      )}

      {artifacts && artifacts.some((a) => !a.expired) && (
        <Panel className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="flex items-center gap-2 text-muted-foreground">
            <FileCode aria-hidden className="size-4 shrink-0" />
            <span className="type-meta">Full audit reports kept with this run</span>
          </div>
          <AuditReportLinks artifacts={artifacts} />
        </Panel>
      )}
    </div>
  );
}
