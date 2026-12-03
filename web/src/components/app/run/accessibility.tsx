import { ArrowUpRight, Check, ChevronRight, Info, X } from "lucide-react";
import { Disclosure } from "#/components/app/disclosure";
import { useState } from "react";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { CodeBlock } from "#/components/app/code-block";
import { Panel, Section } from "#/components/app/page";
import { ScoreRing, lighthouseScoreLabel, lighthouseScoreTone } from "#/components/app/run/performance";
import { StatStrip } from "#/components/app/stat";
import type { StatItem } from "#/components/app/stat";
import { TEXT } from "#/components/app/status";
import type { Tone } from "#/components/app/status";

type Audit = Schemas["AccessibilityAudit"];
type ExtendedAudit = Audit & {
  lighthouseScore?: number | null;
};
type Violation = Schemas["AccessibilityViolation"];
type Impact = Schemas["Impact"];
type Diff = Schemas["AccessibilityDiff"];
type Quality = Schemas["PageQualityResult"] & {
  security?: number | null;
};
type ExtendedQualityAudit = Schemas["PageQualityAudit"] & {
  scoreDisplayMode?: string | null;
  helpUrl?: string | null;
};

/** Accepts only `http:` / `https:` URLs before rendering an external link. */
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

type NormalizedDisplayMode = "informative" | "notApplicable" | "manual" | "error";

function normalizeDisplayMode(mode: string | null | undefined): NormalizedDisplayMode | null {
  if (!mode) return null;
  const key = mode.trim().toLowerCase();
  if (key === "informative") return "informative";
  if (key === "notapplicable" || key === "not-applicable") return "notApplicable";
  if (key === "manual") return "manual";
  if (key === "error") return "error";
  return null;
}

function isNonFailureMode(mode: string | null | undefined): boolean {
  const normalized = normalizeDisplayMode(mode);
  return normalized === "informative" || normalized === "notApplicable" || normalized === "manual";
}

const MODE_BADGE: Record<NormalizedDisplayMode, { label: string; className: string }> = {
  informative: {
    label: "Informative",
    className: "border-info/30 bg-info-subtle text-info-foreground",
  },
  notApplicable: {
    label: "Not applicable",
    className: "border-border bg-neutral-subtle text-neutral-foreground",
  },
  manual: {
    label: "Manual",
    className: "border-border bg-neutral-subtle text-neutral-foreground",
  },
  error: {
    label: "Error",
    className: "border-bad/30 bg-bad-subtle text-bad-foreground",
  },
};

function DisplayModeBadge({ mode }: { mode: string | null | undefined }) {
  const normalized = normalizeDisplayMode(mode);
  if (!normalized) return null;
  const meta = MODE_BADGE[normalized];
  return (
    <span
      className={cn(
        "inline-flex items-center rounded-sm border px-1.5 py-0.5 type-label whitespace-nowrap",
        meta.className,
      )}
    >
      {meta.label}
    </span>
  );
}

const IMPACTS: { impact: Impact; label: string; tone: Tone }[] = [
  { impact: "critical", label: "Critical", tone: "bad" },
  { impact: "serious", label: "Serious", tone: "bad" },
  { impact: "moderate", label: "Moderate", tone: "warn" },
  { impact: "minor", label: "Minor", tone: "neutral" },
];

const targetKey = (target: string[]) => target.join(" >>> ");

function NewMark() {
  return (
    <span className={cn("rounded-sm border border-bad/40 px-1 type-meta whitespace-nowrap", TEXT.bad)}>
      New since last pass
    </span>
  );
}

function RuleRow({
  rule,
  open,
  onToggle,
  isNew,
  newNodes,
}: {
  rule: Violation;
  open: boolean;
  onToggle: () => void;
  isNew: boolean;
  newNodes: Set<string>;
}) {
  const hidden = rule.nodeCount - rule.nodes.length;
  return (
    <li>
      <button
        type="button"
        aria-expanded={open}
        onClick={onToggle}
        className="flex w-full items-center gap-3 px-4 py-2.5 text-left hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
      >
        <ChevronRight
          aria-hidden
          className={cn("size-4 shrink-0 text-faint transition-transform", open && "rotate-90")}
        />
        <span className="min-w-0 flex-1">
          <span className="block truncate">{rule.help}</span>
          <span className="block truncate font-mono type-meta text-muted-foreground">{rule.id}</span>
        </span>
        {(isNew || rule.nodes.some((node) => newNodes.has(targetKey(node.target)))) && <NewMark />}
        <span className="type-meta text-faint tabular-nums whitespace-nowrap">
          {rule.nodeCount} {rule.nodeCount === 1 ? "element" : "elements"}
        </span>
      </button>
      {open && (
        <div className="flex flex-col gap-3 border-t bg-sunken/40 px-4 py-3">
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
            {safeHttpUrl(rule.helpUrl) && (
              <a
                href={safeHttpUrl(rule.helpUrl)!}
                target="_blank"
                rel="noreferrer"
                className="inline-flex items-center gap-1 text-link hover:underline"
              >
                How to fix it <ArrowUpRight className="size-3.5" />
              </a>
            )}
            {(rule.tags ?? []).length > 0 && (
              <span className="font-mono type-meta text-faint">{(rule.tags ?? []).join(", ")}</span>
            )}
          </div>
          <ol className="flex flex-col gap-3">
            {rule.nodes.map((node, index) => (
              <li key={index} className="flex flex-col gap-1.5">
                <div className="flex flex-wrap items-center gap-2">
                  <code className="font-mono type-meta break-all">{node.target.join(" ")}</code>
                  {!isNew && newNodes.has(targetKey(node.target)) && <NewMark />}
                </div>
                <CodeBlock code={node.html} language="html" wrap label="Copy HTML" />
                {node.failureSummary && (
                  <p className="type-meta whitespace-pre-line text-muted-foreground">{node.failureSummary}</p>
                )}
              </li>
            ))}
          </ol>
          {hidden > 0 && (
            <p className="type-meta text-faint">
              {hidden} more {hidden === 1 ? "element" : "elements"} not kept with the run.
            </p>
          )}
        </div>
      )}
    </li>
  );
}

/** Violations grouped by impact, each rule opening onto the elements that failed it. */
export function AccessibilityViolations({ audit, diff }: { audit: Audit; diff?: Diff | null }) {
  const newRules = new Set(diff?.newRules ?? []);
  const newNodes = new Map<string, Set<string>>();
  for (const node of diff?.newNodes ?? []) {
    const set = newNodes.get(node.rule) ?? new Set<string>();
    set.add(targetKey(node.target));
    newNodes.set(node.rule, set);
  }
  const [open, setOpen] = useState<string | undefined>(audit.violations[0]?.id);
  const groups = IMPACTS.map((group) => ({
    ...group,
    rules: audit.violations.filter((rule) => (rule.impact ?? "minor") === group.impact),
  })).filter((group) => group.rules.length > 0);
  if (groups.length === 0) {
    return (
      <Panel className="flex items-center gap-2 px-4 py-3">
        <Check aria-hidden className="size-4 text-ok-foreground" />
        No rule {audit.tags && audit.tags.length > 0 ? `tagged ${audit.tags.join(", ")}` : ""} found a violation.
      </Panel>
    );
  }
  return (
    <div className="flex flex-col gap-4">
      {groups.map((group) => (
        <div key={group.impact} className="flex flex-col gap-2">
          <h3 className={cn("type-label", TEXT[group.tone])}>
            {group.label} <span className="tabular-nums">({group.rules.length})</span>
          </h3>
          <Panel>
            <ul className="divide-y">
              {group.rules.map((rule) => (
                <RuleRow
                  key={rule.id}
                  rule={rule}
                  open={open === rule.id}
                  onToggle={() => setOpen(open === rule.id ? undefined : rule.id)}
                  isNew={newRules.has(rule.id)}
                  newNodes={newNodes.get(rule.id) ?? new Set()}
                />
              ))}
            </ul>
          </Panel>
        </div>
      ))}
    </div>
  );
}

function PageQualityAuditRow({ audit, nonFailure = false }: { audit: ExtendedQualityAudit; nonFailure?: boolean }) {
  const helpHref = safeHttpUrl(audit.helpUrl);
  const mode = audit.scoreDisplayMode;
  return (
    <li className="flex flex-col gap-2 px-4 py-3">
      <div className="flex items-start gap-2">
        {nonFailure ? (
          <Info aria-hidden className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
        ) : (
          <X aria-label="Failed" className="mt-0.5 size-4 shrink-0 text-bad-foreground" />
        )}
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-medium">{audit.title}</span>
            <DisplayModeBadge mode={mode} />
          </div>
          <div className="flex flex-wrap items-center gap-x-3 gap-y-0.5">
            <span className="font-mono type-meta text-faint">
              {audit.id}, {audit.category === "seo" ? "SEO" : "best practices"}
            </span>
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
          {audit.explanation && <p className="mt-1 text-muted-foreground">{audit.explanation}</p>}
        </div>
      </div>
      {(audit.items ?? []).map((item, index) => (
        <div key={index} className="ml-6 flex flex-col gap-1">
          <code className="font-mono type-meta break-all">{item.selector}</code>
          <CodeBlock code={item.snippet} language="html" wrap label="Copy HTML" />
          {item.detail && <p className="type-meta text-muted-foreground">{item.detail}</p>}
        </div>
      ))}
      {audit.itemCount > (audit.items ?? []).length && (
        <p className="ml-6 type-meta text-faint">
          {audit.itemCount - (audit.items ?? []).length} more not kept with the run.
        </p>
      )}
    </li>
  );
}

const MODE_ORDER: Record<string, number> = {
  informative: 0,
  manual: 1,
  notApplicable: 2,
};

function nonFailureSummary(audits: ExtendedQualityAudit[]): string {
  const counts = { informative: 0, manual: 0, notApplicable: 0 };
  for (const audit of audits) {
    const mode = normalizeDisplayMode(audit.scoreDisplayMode);
    if (mode === "informative") counts.informative += 1;
    else if (mode === "manual") counts.manual += 1;
    else if (mode === "notApplicable") counts.notApplicable += 1;
  }
  const parts = [
    counts.informative > 0 && `${counts.informative} informative`,
    counts.manual > 0 && `${counts.manual} manual`,
    counts.notApplicable > 0 && `${counts.notApplicable} not applicable`,
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(", ") : `${audits.length} non-scored`;
}

function PageQuality({ quality }: { quality: Quality }) {
  const audits = quality.audits as ExtendedQualityAudit[];
  const failing = audits.filter((audit) => !audit.passed && !isNonFailureMode(audit.scoreDisplayMode));
  const nonFailures = audits
    .filter((audit) => isNonFailureMode(audit.scoreDisplayMode))
    .sort(
      (a, b) =>
        (MODE_ORDER[normalizeDisplayMode(a.scoreDisplayMode) ?? ""] ?? 9) -
        (MODE_ORDER[normalizeDisplayMode(b.scoreDisplayMode) ?? ""] ?? 9),
    );
  const passed = audits.filter((audit) => audit.passed && !isNonFailureMode(audit.scoreDisplayMode));

  return (
    <div className="flex flex-col gap-3">
      {failing.length === 0 ? (
        <p className="text-muted-foreground">
          {nonFailures.length > 0 ? "Every scored audit passed." : "Every audit passed."}
        </p>
      ) : (
        <Panel>
          <ul className="divide-y">
            {failing.map((audit) => (
              <PageQualityAuditRow key={audit.id} audit={audit} />
            ))}
          </ul>
        </Panel>
      )}
      {nonFailures.length > 0 && (
        <Disclosure label={`Other audits (${nonFailureSummary(nonFailures)})`}>
          <Panel>
            <ul className="divide-y">
              {nonFailures.map((audit) => (
                <PageQualityAuditRow key={audit.id} audit={audit} nonFailure />
              ))}
            </ul>
          </Panel>
        </Disclosure>
      )}
      <p className="type-meta text-faint">Passed: {passed.map((audit) => audit.id).join(", ") || "none"}.</p>
    </div>
  );
}

/** Everything an accessibility run found: counts, violations by impact, page quality, and what needs a person. */
/** What the audit ran and over which rules, as the panel's one-line description. */
export function auditScope(audit: Audit): string {
  return [
    `${audit.engine || "axe-core"} on ${audit.url}`,
    audit.tags && audit.tags.length > 0 ? `rules tagged ${audit.tags.join(", ")}` : "every rule",
  ].join(", ");
}

export function AccessibilityAudit({ audit, diff }: { audit: Audit; diff?: Diff | null }) {
  const extended = audit as ExtendedAudit;
  const stats: StatItem[] = IMPACTS.map(({ impact, label, tone }) => {
    const count = audit.counts[impact];
    return {
      label,
      value: String(count),
      sub: count === 1 ? "rule" : "rules",
      tone: count > 0 && tone !== "neutral" ? (tone as "bad" | "warn") : undefined,
    };
  });
  const review = audit.needsReview ?? [];
  const ignored = audit.ignored ?? [];
  const fixed = diff?.fixedRules ?? [];
  return (
    <div className="flex flex-col gap-4">
      {extended.lighthouseScore != null && (
        <Panel className="flex items-center gap-3.5 px-4 py-3.5">
          <ScoreRing score={extended.lighthouseScore} label="Lighthouse accessibility" />
          <div className="flex flex-col gap-0.5">
            <div className="flex flex-wrap items-center gap-2">
              <span className="type-subheading">Lighthouse accessibility</span>
              <span className={cn("type-meta font-medium", TEXT[lighthouseScoreTone(extended.lighthouseScore)])}>
                {lighthouseScoreLabel(extended.lighthouseScore)}
              </span>
            </div>
            <p className="type-meta text-muted-foreground">Lighthouse category score (0–100).</p>
          </div>
        </Panel>
      )}
      <StatStrip items={stats} />
      <AccessibilityViolations audit={audit} diff={diff} />
      {fixed.length > 0 && (
        <p className="text-muted-foreground">
          Fixed since the last pass: <span className="font-mono type-meta">{fixed.join(", ")}</span>.
        </p>
      )}
      {ignored.length > 0 && (
        <p className="text-muted-foreground">
          Also violated, and ignored by this check: <span className="font-mono type-meta">{ignored.join(", ")}</span>.
        </p>
      )}
      {review.length > 0 && (
        <Disclosure label={`${review.length} ${review.length === 1 ? "rule needs" : "rules need"} a person to decide`}>
          <ul className="flex flex-col gap-1.5">
            {review.map((rule) => {
              const helpHref = safeHttpUrl(rule.helpUrl);
              return (
                <li key={rule.id} className="flex flex-wrap items-baseline gap-x-2">
                  {helpHref ? (
                    <a href={helpHref} target="_blank" rel="noreferrer" className="text-link hover:underline">
                      {rule.help}
                    </a>
                  ) : (
                    <span>{rule.help}</span>
                  )}
                  <span className="font-mono type-meta text-faint">
                    {rule.id}, {rule.nodeCount} {rule.nodeCount === 1 ? "element" : "elements"}
                  </span>
                </li>
              );
            })}
          </ul>
        </Disclosure>
      )}
    </div>
  );
}

function qualityTone(score: number | null | undefined): "bad" | "warn" | undefined {
  if (score == null) return undefined;
  const tone = lighthouseScoreTone(score);
  return tone === "ok" ? undefined : tone;
}

export function PageQualityScores({ quality }: { quality: NonNullable<Audit["pageQuality"]> }) {
  const extended = quality as Quality;
  const items: StatItem[] = [
    {
      label: "SEO",
      value: extended.seo == null ? "—" : String(extended.seo),
      sub: "of 100",
      tone: qualityTone(extended.seo),
    },
    {
      label: "Best practices",
      value: extended.bestPractices == null ? "—" : String(extended.bestPractices),
      sub: "of 100",
      tone: qualityTone(extended.bestPractices),
    },
  ];
  if (extended.security != null) {
    items.push({
      label: "Security",
      value: String(extended.security),
      sub: "of 100",
      tone: qualityTone(extended.security),
    });
  }
  return (
    <div className="flex flex-col gap-3">
      <StatStrip items={items} />
      <PageQuality quality={extended} />
    </div>
  );
}

export function AccessibilityEvidence({
  audit,
  diff,
  screenshot,
}: {
  audit: Audit;
  diff?: Diff | null;
  screenshot?: string;
}) {
  const quality = audit.pageQuality;
  return (
    <>
      <Section id="accessibility" title="Accessibility" description={auditScope(audit)}>
        <AccessibilityAudit audit={audit} diff={diff} />
      </Section>
      {quality && (
        <Section
          id="page-quality"
          title="Page quality"
          description="Lighthouse's SEO and best-practices audits; a score is the share of the audits that applied and passed."
        >
          <PageQualityScores quality={quality} />
        </Section>
      )}
      {screenshot && (
        <Section id="screenshot" title="Screenshot">
          <img src={screenshot} alt="The page as it was audited" className="rounded-lg border" />
        </Section>
      )}
    </>
  );
}
