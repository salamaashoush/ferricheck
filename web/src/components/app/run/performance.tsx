import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { Disclosure } from "#/components/app/disclosure";
import { Panel } from "#/components/app/page";
import { StatStrip } from "#/components/app/stat";
import type { StatItem } from "#/components/app/stat";
import { DOT, TEXT } from "#/components/app/status";
import { ms } from "#/lib/format";

export type BootupScript = {
  url: string;
  totalMs: number;
  scriptingMs: number;
  scriptParseCompileMs: number;
};

/**
 * Extends `WebVitals` with optional Lighthouse 13.7.0 diagnostic fields so the
 * UI reads them cleanly both before and after OpenAPI schema regeneration.
 */
export type ExtendedWebVitals = Schemas["WebVitals"] & {
  score?: number | null;
  observedScore?: number | null;
  tbtMs?: number | null;
  inpMs?: number | null;
  ttiMs?: number | null;
  speedIndexMs?: number | null;
  simulatedFcpMs?: number | null;
  simulatedLcpMs?: number | null;
  simulatedTbtMs?: number | null;
  simulatedTtiMs?: number | null;
  longTasksCount?: number | null;
  mainThreadMs?: number | null;
  bootupScripts?: BootupScript[] | null;
};

export type ScoreTone = "ok" | "warn" | "bad";

export function clampScore(score: number): number {
  return Math.max(0, Math.min(100, Math.round(score)));
}

/** Lighthouse score bands: green >= 90, amber 50–89, red < 50. */
export function lighthouseScoreTone(score: number): ScoreTone {
  const value = clampScore(score);
  if (value >= 90) return "ok";
  if (value >= 50) return "warn";
  return "bad";
}

export function lighthouseScoreLabel(score: number): string {
  const tone = lighthouseScoreTone(score);
  if (tone === "ok") return "Good";
  if (tone === "warn") return "Needs improvement";
  return "Poor";
}

const RING_STROKE: Record<ScoreTone, string> = {
  ok: "stroke-ok",
  warn: "stroke-warn",
  bad: "stroke-bad",
};

const RING_FILL: Record<ScoreTone, string> = {
  ok: "fill-ok-subtle",
  warn: "fill-warn-subtle",
  bad: "fill-bad-subtle",
};

const PILL_STYLE: Record<ScoreTone, string> = {
  ok: "border-ok/30 bg-ok-subtle text-ok-foreground",
  warn: "border-warn/30 bg-warn-subtle text-warn-foreground",
  bad: "border-bad/30 bg-bad-subtle text-bad-foreground",
};

/** Circular 0–100 Lighthouse score gauge, styled with the design system's status tokens. */
export function ScoreRing({ score, label, size = "md" }: { score: number; label: string; size?: "sm" | "md" }) {
  const clamped = clampScore(score);
  const tone = lighthouseScoreTone(clamped);
  const dim = size === "sm" ? 40 : 52;
  const strokeWidth = size === "sm" ? 3.5 : 4;
  const radius = (dim - strokeWidth) / 2;
  const circumference = 2 * Math.PI * radius;
  const dashOffset = circumference * (1 - clamped / 100);

  return (
    <div
      role="img"
      aria-label={`${label} score ${clamped} out of 100 (${lighthouseScoreLabel(clamped)})`}
      className="relative inline-flex shrink-0 items-center justify-center"
      style={{ width: dim, height: dim }}
    >
      <svg width={dim} height={dim} viewBox={`0 0 ${dim} ${dim}`} aria-hidden="true" className="-rotate-90">
        <circle
          cx={dim / 2}
          cy={dim / 2}
          r={radius}
          className={cn(RING_FILL[tone], "stroke-border")}
          strokeWidth={strokeWidth}
        />
        <circle
          cx={dim / 2}
          cy={dim / 2}
          r={radius}
          fill="none"
          className={RING_STROKE[tone]}
          strokeWidth={strokeWidth}
          strokeLinecap="round"
          strokeDasharray={circumference}
          strokeDashoffset={dashOffset}
        />
      </svg>
      <span
        className={cn("absolute font-semibold tabular-nums", size === "sm" ? "type-meta" : "type-heading", TEXT[tone])}
      >
        {clamped}
      </span>
    </div>
  );
}

/** Compact inline badge for a secondary 0–100 Lighthouse score. */
export function ScoreBadge({ score, label }: { score: number; label: string }) {
  const clamped = clampScore(score);
  const tone = lighthouseScoreTone(clamped);
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 type-meta font-medium whitespace-nowrap tabular-nums",
        PILL_STYLE[tone],
      )}
    >
      <span aria-hidden className={cn("size-1.5 shrink-0 rounded-full", DOT[tone])} />
      <span>{label}</span>
      <span className="font-semibold">{clamped}</span>
    </span>
  );
}

/** Lighthouse / Core Web Vitals "good" and "poor" thresholds. */
const RATING: Record<string, [number, number]> = {
  lcpMs: [2500, 4000],
  fcpMs: [1800, 3000],
  cls: [0.1, 0.25],
  ttfbMs: [800, 1800],
  tbtMs: [200, 600],
  inpMs: [200, 500],
  ttiMs: [3800, 7300],
  speedIndexMs: [3400, 5800],
};

function rateMetric(key: string, value: number | null | undefined): ScoreTone | undefined {
  const bounds = RATING[key];
  if (value == null || !bounds) return undefined;
  if (value <= bounds[0]) return "ok";
  if (value <= bounds[1]) return "warn";
  return "bad";
}

const RATING_TEXT: Record<ScoreTone, string> = {
  ok: "good",
  warn: "needs improvement",
  bad: "poor",
};

function formatTransfer(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

function formatDelta(simulated: number, observed: number | null | undefined): string {
  if (observed == null) return "—";
  const diff = simulated - observed;
  if (Math.abs(diff) < 1) return "0 ms";
  const sign = diff > 0 ? "+" : "−";
  return `${sign}${ms(Math.abs(diff))}`;
}

function scriptLabel(rawUrl: string): string {
  try {
    const parsed = new URL(rawUrl);
    const path = parsed.pathname === "/" ? "" : parsed.pathname;
    const text = `${parsed.host}${path}`;
    return text || rawUrl;
  } catch {
    return rawUrl;
  }
}

/** Whether `vitals` carries any Lighthouse 13.7.0 diagnostic fields beyond base Web Vitals. */
export function hasLighthouseDiagnostics(vitals: Schemas["WebVitals"]): boolean {
  const v = vitals as ExtendedWebVitals;
  return (
    v.score != null ||
    v.observedScore != null ||
    v.tbtMs != null ||
    v.inpMs != null ||
    v.ttiMs != null ||
    v.speedIndexMs != null ||
    v.simulatedFcpMs != null ||
    v.simulatedLcpMs != null ||
    v.simulatedTbtMs != null ||
    v.simulatedTtiMs != null ||
    v.mainThreadMs != null ||
    v.longTasksCount != null ||
    (v.bootupScripts?.length ?? 0) > 0
  );
}

/**
 * Full performance run breakdown: Lighthouse 0–100 score ring, Core Web Vitals
 * and extended metrics (TBT, INP, TTI, Speed Index), Lantern simulated vs
 * observed comparison, and collapsible main-thread / bootup script diagnostics.
 */
export function PerformanceDiagnostics({ vitals }: { vitals: Schemas["WebVitals"] }) {
  const v = vitals as ExtendedWebVitals;

  const stat = (key: string, label: string, raw: number | null | undefined, formatted: string): StatItem => {
    const tone = rateMetric(key, raw);
    return {
      label,
      value: formatted,
      tone: tone === "ok" ? undefined : tone,
      sub: tone ? RATING_TEXT[tone] : "",
    };
  };

  const items: StatItem[] = [
    stat("lcpMs", "LCP", v.lcpMs, ms(v.lcpMs)),
    stat("fcpMs", "FCP", v.fcpMs, ms(v.fcpMs)),
    stat("cls", "CLS", v.cls, v.cls == null ? "—" : v.cls.toFixed(3)),
    stat("ttfbMs", "TTFB", v.ttfbMs, ms(v.ttfbMs)),
  ];

  if (v.tbtMs != null) items.push(stat("tbtMs", "TBT", v.tbtMs, ms(v.tbtMs)));
  if (v.inpMs != null) items.push(stat("inpMs", "INP", v.inpMs, ms(v.inpMs)));
  if (v.ttiMs != null) items.push(stat("ttiMs", "TTI", v.ttiMs, ms(v.ttiMs)));
  if (v.speedIndexMs != null) items.push(stat("speedIndexMs", "Speed Index", v.speedIndexMs, ms(v.speedIndexMs)));

  items.push(
    { label: "Load", value: ms(v.loadMs), sub: "" },
    { label: "Requests", value: String(v.requests), sub: formatTransfer(v.transferBytes) },
  );

  const primaryScore = v.score ?? v.observedScore;
  const primaryIsSimulated = v.score != null;
  const showObservedBeside =
    v.score != null && v.observedScore != null && clampScore(v.observedScore) !== clampScore(v.score);

  const simulatedRows = [
    { label: "FCP", simulated: v.simulatedFcpMs, observed: v.fcpMs },
    { label: "LCP", simulated: v.simulatedLcpMs, observed: v.lcpMs },
    { label: "TBT", simulated: v.simulatedTbtMs, observed: v.tbtMs },
    { label: "TTI", simulated: v.simulatedTtiMs, observed: v.ttiMs },
  ].filter(
    (row): row is { label: string; simulated: number; observed: number | null | undefined } => row.simulated != null,
  );

  const bootupScripts = v.bootupScripts ?? [];
  const hasMainThread = v.mainThreadMs != null || v.longTasksCount != null || bootupScripts.length > 0;

  return (
    <div className="flex flex-col gap-4">
      {primaryScore != null && (
        <Panel className="flex flex-wrap items-center justify-between gap-4 px-4 py-3.5">
          <div className="flex items-center gap-3.5">
            <ScoreRing score={primaryScore} label="Lighthouse performance" />
            <div className="flex flex-col gap-0.5">
              <div className="flex flex-wrap items-center gap-2">
                <span className="type-subheading">Lighthouse performance</span>
                <span className={cn("type-meta font-medium", TEXT[lighthouseScoreTone(primaryScore)])}>
                  {lighthouseScoreLabel(primaryScore)}
                </span>
              </div>
              <p className="type-meta text-muted-foreground">
                {primaryIsSimulated ? "Lantern simulated score (0–100)." : "Observed trace score (0–100)."}
              </p>
            </div>
          </div>
          {showObservedBeside && v.observedScore != null && <ScoreBadge score={v.observedScore} label="Observed" />}
        </Panel>
      )}

      <StatStrip items={items} />

      {simulatedRows.length > 0 && (
        <Panel className="overflow-hidden">
          <div className="flex items-center justify-between gap-2 border-b bg-sunken px-4 py-2.5">
            <h3 className="type-label text-muted-foreground">Lantern simulated vs observed</h3>
            <span className="type-meta text-faint">Throttled estimate against measured trace</span>
          </div>
          <div className="overflow-x-auto">
            <table className="w-full border-collapse text-left">
              <thead>
                <tr className="border-b type-label text-muted-foreground">
                  <th scope="col" className="px-4 py-2 font-medium">
                    Metric
                  </th>
                  <th scope="col" className="px-4 py-2 text-right font-medium">
                    Lantern simulated
                  </th>
                  <th scope="col" className="px-4 py-2 text-right font-medium">
                    Observed
                  </th>
                  <th scope="col" className="px-4 py-2 text-right font-medium">
                    Difference
                  </th>
                </tr>
              </thead>
              <tbody className="divide-y">
                {simulatedRows.map((row) => (
                  <tr key={row.label}>
                    <td className="px-4 py-2 font-medium">{row.label}</td>
                    <td className="px-4 py-2 text-right tabular-nums">{ms(row.simulated)}</td>
                    <td className="px-4 py-2 text-right text-muted-foreground tabular-nums">{ms(row.observed)}</td>
                    <td className="px-4 py-2 text-right text-faint tabular-nums">
                      {formatDelta(row.simulated, row.observed)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </Panel>
      )}

      {hasMainThread && (
        <Panel className="flex flex-col gap-3 p-4">
          <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-2">
            <h3 className="type-subheading">Main-thread work</h3>
            <div className="flex flex-wrap items-center gap-x-5 gap-y-1 type-meta tabular-nums">
              {v.mainThreadMs != null && (
                <span>
                  <span className="text-muted-foreground">Total work </span>
                  <span className="font-medium text-foreground">{ms(v.mainThreadMs)}</span>
                </span>
              )}
              {v.longTasksCount != null && (
                <span>
                  <span className="text-muted-foreground">Long tasks </span>
                  <span className="font-medium text-foreground">{v.longTasksCount}</span>
                </span>
              )}
            </div>
          </div>

          {bootupScripts.length > 0 && (
            <Disclosure
              label={`Top bootup scripts (${bootupScripts.length})`}
              defaultOpen={false}
              className="border-t pt-3"
            >
              <div className="overflow-x-auto rounded-md border">
                <table className="w-full border-collapse text-left">
                  <thead>
                    <tr className="border-b bg-sunken type-label text-muted-foreground">
                      <th scope="col" className="px-3 py-2 font-medium">
                        Script
                      </th>
                      <th scope="col" className="px-3 py-2 text-right font-medium whitespace-nowrap">
                        Total
                      </th>
                      <th scope="col" className="px-3 py-2 text-right font-medium whitespace-nowrap">
                        Scripting
                      </th>
                      <th scope="col" className="px-3 py-2 text-right font-medium whitespace-nowrap">
                        Parse &amp; compile
                      </th>
                    </tr>
                  </thead>
                  <tbody className="divide-y">
                    {bootupScripts.map((script, index) => (
                      <tr key={`${script.url}-${index}`}>
                        <td className="max-w-[340px] truncate px-3 py-2 font-mono type-meta" title={script.url}>
                          {scriptLabel(script.url)}
                        </td>
                        <td className="px-3 py-2 text-right font-medium whitespace-nowrap tabular-nums">
                          {ms(script.totalMs)}
                        </td>
                        <td className="px-3 py-2 text-right text-muted-foreground whitespace-nowrap tabular-nums">
                          {ms(script.scriptingMs)}
                        </td>
                        <td className="px-3 py-2 text-right text-muted-foreground whitespace-nowrap tabular-nums">
                          {ms(script.scriptParseCompileMs)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </Disclosure>
          )}
        </Panel>
      )}
    </div>
  );
}
