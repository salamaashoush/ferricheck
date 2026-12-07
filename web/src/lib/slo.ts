import { ms } from "#/lib/format";
import type { Tone } from "#/components/app/status";

/** Format a burn-rate window expressed in minutes: `5m`, `1h`, `6h`, `24h`, `3d`. */
export function formatWindowMinutes(minutes: number): string {
  if (minutes < 60) return `${minutes}m`;
  if (minutes % 1440 === 0 && minutes >= 2880) return `${minutes / 1440}d`;
  if (minutes % 60 === 0) return `${minutes / 60}h`;
  return `${Math.floor(minutes / 60)}h ${minutes % 60}m`;
}

/** Format a burn-rate multiplier like `14.4x`, `6.0x`, `3.0x`. */
export function formatBurnRate(rate: number): string {
  return `${rate.toFixed(1)}x`;
}

/** Format an SLO percentage target or attainment with up to 3 decimals (e.g. `99.9%`, `99.95%`, `100%`). */
export function formatSloPercent(value: number): string {
  if (!Number.isFinite(value)) return "—";
  if (value >= 100) return "100%";
  const rounded = Number(value.toFixed(value >= 99 ? 3 : 2));
  return `${rounded}%`;
}

/** Format the remaining error budget percentage (`82.5%`, `0%`, `-14.2%`). */
export function formatBudgetRemaining(pct: number): string {
  if (!Number.isFinite(pct)) return "—";
  if (Math.abs(pct) < 0.05) return "0%";
  return `${Number(pct.toFixed(1))}%`;
}

/** Semantic tone for the remaining error budget bar. */
export function budgetTone(remainingPct: number): Tone {
  if (remainingPct <= 15) return "bad";
  if (remainingPct <= 50) return "warn";
  return "ok";
}

/** Clamped progress bar fill width in `[0, 100]`. */
export function budgetBarPercent(remainingPct: number): number {
  if (!Number.isFinite(remainingPct)) return 0;
  return Math.max(0, Math.min(100, remainingPct));
}

/** Format exhaustion ETA minutes from `SloEvaluation.exhaustionEtaMinutes`. */
export function formatExhaustionEta(minutes: number | null | undefined): { label: string; tone: Tone } {
  if (minutes == null || !Number.isFinite(minutes)) return { label: "Not burning", tone: "neutral" };
  if (minutes <= 0) return { label: "Exhausted", tone: "bad" };
  return {
    label: ms(minutes * 60_000),
    tone: minutes <= 360 ? "bad" : minutes <= 2880 ? "warn" : "neutral",
  };
}

/** Validate that a user-supplied URL uses `http:` or `https:` before rendering as an external link. */
export function safeExternalHref(url: string | null | undefined): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" || parsed.protocol === "https:") return parsed.toString();
    return null;
  } catch {
    return null;
  }
}
