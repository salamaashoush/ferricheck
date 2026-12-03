import { useMutation } from "@tanstack/react-query";
import { Bug, CircleHelp, ExternalLink, MessageSquareText, RefreshCw, Server, Wrench, X } from "lucide-react";
import type { LucideIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import type { SuiteTest, TestTriage, TriageCategory } from "#/api/queries";
import { TEXT } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import { Textarea } from "#/components/ui/textarea";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

const NOTE_MAX_LENGTH = 1000;

export type TriageCategoryMeta = {
  value: TriageCategory;
  label: string;
  tone: Tone;
  badgeClass: string;
  icon: LucideIcon;
};

export const TRIAGE_CATEGORIES: readonly TriageCategoryMeta[] = [
  {
    value: "product_bug",
    label: "Product bug",
    tone: "bad",
    badgeClass: "border-bad/30 bg-bad-subtle text-bad-foreground",
    icon: Bug,
  },
  {
    value: "automation_bug",
    label: "Automation bug",
    tone: "warn",
    badgeClass: "border-warn/30 bg-warn-subtle text-warn-foreground",
    icon: Wrench,
  },
  {
    value: "environment",
    label: "Environment",
    tone: "info",
    badgeClass: "border-info/30 bg-info-subtle text-info-foreground",
    icon: Server,
  },
  {
    value: "flaky",
    label: "Flaky",
    tone: "warn",
    badgeClass: "border-warn/30 bg-warn-subtle text-warn-foreground",
    icon: RefreshCw,
  },
  {
    value: "to_investigate",
    label: "To investigate",
    tone: "neutral",
    badgeClass: "border-border bg-muted text-muted-foreground",
    icon: CircleHelp,
  },
] as const;

export const TRIAGE_CATEGORY_META: Record<TriageCategory, TriageCategoryMeta> = {
  product_bug: TRIAGE_CATEGORIES[0]!,
  automation_bug: TRIAGE_CATEGORIES[1]!,
  environment: TRIAGE_CATEGORIES[2]!,
  flaky: TRIAGE_CATEGORIES[3]!,
  to_investigate: TRIAGE_CATEGORIES[4]!,
};

export type IssueLinkProvider = "github" | "gitlab" | "linear" | "jira" | "link";

export type ParsedIssueLink = {
  label: string;
  provider: IssueLinkProvider;
};

/**
 * Parses an issue tracker URL into a compact label and provider.
 * Accepts only `http://` and `https://` URLs so unsafe schemes can never be rendered as links.
 */
export function parseIssueLink(url: string): ParsedIssueLink | null {
  const trimmed = url.trim();
  if (!trimmed) return null;
  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  if (!parsed.hostname) return null;

  const host = parsed.hostname.toLowerCase();
  const path = parsed.pathname;

  const gitlabIssue = path.match(/\/-\/issues\/(\d+)(?:\/|$)/);
  if (gitlabIssue?.[1]) {
    return { label: `#${gitlabIssue[1]}`, provider: "gitlab" };
  }
  if (host === "gitlab.com" || host.endsWith(".gitlab.com")) {
    const legacyGitlab = path.match(/\/issues\/(\d+)(?:\/|$)/);
    if (legacyGitlab?.[1]) {
      return { label: `#${legacyGitlab[1]}`, provider: "gitlab" };
    }
  }

  const githubIssue = path.match(/\/issues\/(\d+)(?:\/|$)/);
  if (githubIssue?.[1]) {
    return { label: `#${githubIssue[1]}`, provider: "github" };
  }
  const githubPull = path.match(/\/pull\/(\d+)(?:\/|$)/);
  if (githubPull?.[1]) {
    return { label: `PR #${githubPull[1]}`, provider: "github" };
  }

  const linearIssue = path.match(/\/issue\/([A-Za-z][A-Za-z0-9]*-\d+)(?:\/|$)/);
  if (linearIssue?.[1]) {
    return { label: linearIssue[1].toUpperCase(), provider: "linear" };
  }

  const jiraIssue = path.match(/\/browse\/([A-Za-z][A-Za-z0-9_]*-\d+)(?:\/|$)/);
  if (jiraIssue?.[1]) {
    return { label: jiraIssue[1].toUpperCase(), provider: "jira" };
  }

  return { label: parsed.hostname, provider: "link" };
}

/** Whether a test outcome participates in failure triage counts and filters. */
export function isTriageableOutcome(outcome: string): boolean {
  return outcome === "failed" || outcome === "flaky" || outcome === "muted";
}

export type TriageCounts = {
  total: number;
  untriaged: number;
  byCategory: Record<TriageCategory, number>;
};

/** Computes triage summary counts over failed, flaky, and muted tests in a suite run. */
export function computeTriageCounts(tests: readonly Pick<SuiteTest, "outcome" | "triage">[]): TriageCounts {
  const byCategory: Record<TriageCategory, number> = {
    product_bug: 0,
    automation_bug: 0,
    environment: 0,
    flaky: 0,
    to_investigate: 0,
  };
  let total = 0;
  let untriaged = 0;

  for (const test of tests) {
    if (!isTriageableOutcome(test.outcome)) continue;
    total += 1;
    const category = test.triage?.category;
    if (category && Object.hasOwn(byCategory, category)) {
      byCategory[category] += 1;
    } else {
      untriaged += 1;
    }
  }

  return { total, untriaged, byCategory };
}

/** Inline failure triage badge showing category, safe external issue link, and optional note tooltip. */
export function TriageBadge({
  triage,
  compact = false,
  className,
}: {
  triage?: TestTriage | null;
  compact?: boolean;
  className?: string;
}) {
  if (!triage) return null;
  const meta = triage.category ? TRIAGE_CATEGORY_META[triage.category] : null;
  const trimmedUrl = triage.issueUrl?.trim() ?? "";
  const issue = trimmedUrl ? parseIssueLink(trimmedUrl) : null;
  const note = triage.note?.trim() ?? "";

  if (!meta && !issue && !note) return null;

  const Icon = meta?.icon;

  return (
    <span className={cn("inline-flex flex-wrap items-center gap-1", className)}>
      {meta && Icon && (
        <span
          className={cn(
            "inline-flex items-center gap-1 rounded-sm border font-medium whitespace-nowrap",
            compact ? "px-1.5 py-0.5 text-[11px] leading-none" : "px-2 py-0.5 text-xs leading-tight",
            meta.badgeClass,
          )}
        >
          <Icon className={compact ? "size-3 shrink-0" : "size-3.5 shrink-0"} aria-hidden />
          {meta.label}
        </span>
      )}
      {issue && (
        <a
          href={trimmedUrl}
          target="_blank"
          rel="noopener noreferrer"
          title={trimmedUrl}
          onClick={(event) => event.stopPropagation()}
          className={cn(
            "relative z-10 inline-flex items-center gap-1 rounded-sm border border-border bg-card font-mono text-link whitespace-nowrap hover:bg-muted hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
            compact ? "px-1.5 py-0.5 text-[11px] leading-none" : "px-2 py-0.5 text-xs leading-tight",
          )}
        >
          {issue.label}
          <ExternalLink className="size-2.5 shrink-0" aria-hidden />
        </a>
      )}
      {note && (
        <Tooltip>
          <TooltipTrigger asChild>
            <span
              tabIndex={0}
              role="note"
              aria-label="Triage note"
              onClick={(event) => event.stopPropagation()}
              className={cn(
                "relative z-10 inline-flex items-center rounded-sm border border-border bg-card text-muted-foreground hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
                compact ? "p-0.5" : "px-1.5 py-0.5",
              )}
            >
              <MessageSquareText className="size-3" aria-hidden />
            </span>
          </TooltipTrigger>
          <TooltipContent className="max-w-xs break-words whitespace-pre-wrap">{note}</TooltipContent>
        </Tooltip>
      )}
    </span>
  );
}

/** Compact failure triage editor rendered inside the Suite Test detail sheet. */
export function TriageEditor({
  org,
  project,
  runId,
  testId,
  initialTriage,
  canEdit,
  onSaved,
}: {
  org: string;
  project: string;
  runId: string;
  testId: string;
  initialTriage?: TestTriage | null;
  canEdit: boolean;
  onSaved?: (triage: TestTriage | null) => void;
}) {
  const [category, setCategory] = useState<TriageCategory | null>(initialTriage?.category ?? null);
  const [issueUrl, setIssueUrl] = useState(initialTriage?.issueUrl ?? "");
  const [note, setNote] = useState(initialTriage?.note ?? "");
  const [urlTouched, setUrlTouched] = useState(false);

  useEffect(() => {
    setCategory(initialTriage?.category ?? null);
    setIssueUrl(initialTriage?.issueUrl ?? "");
    setNote(initialTriage?.note ?? "");
    setUrlTouched(false);
  }, [testId, initialTriage]);

  const trimmedUrl = issueUrl.trim();
  const parsedIssue = trimmedUrl ? parseIssueLink(trimmedUrl) : null;
  const urlInvalid = trimmedUrl.length > 0 && parsedIssue === null;
  const trimmedNote = note.trim();

  const initialCategory = initialTriage?.category ?? null;
  const initialIssueUrl = initialTriage?.issueUrl?.trim() ?? "";
  const initialNote = initialTriage?.note?.trim() ?? "";
  const isDirty = category !== initialCategory || trimmedUrl !== initialIssueUrl || trimmedNote !== initialNote;
  const hasExisting = Boolean(initialTriage);

  const upsert = useMutation({
    mutationFn: async (payload: { category: TriageCategory | null; issueUrl: string | null; note: string | null }) => {
      const { api, unwrap } = await import("#/api/client");
      return unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/tests/{test_id}/triage", {
          params: { path: { org, project, id: runId, test_id: testId } },
          body: payload,
        }),
      );
    },
    onSuccess: (res, payload) => {
      toast.success(
        payload.category === null && payload.issueUrl === null && payload.note === null
          ? "Triage cleared"
          : "Triage saved",
      );
      onSaved?.(res.triage ?? null);
    },
    onError: (error) => {
      void import("#/api/client").then(({ errorMessage }) => {
        toast.error(errorMessage(error));
      });
    },
  });

  const handleSave = () => {
    setUrlTouched(true);
    if (urlInvalid) return;
    upsert.mutate({
      category,
      issueUrl: trimmedUrl || null,
      note: trimmedNote || null,
    });
  };

  const handleClear = () => {
    upsert.mutate(
      { category: null, issueUrl: null, note: null },
      {
        onSuccess: () => {
          setCategory(null);
          setIssueUrl("");
          setNote("");
          setUrlTouched(false);
        },
      },
    );
  };

  if (!canEdit) {
    return (
      <section aria-label="Failure triage" className="rounded-lg border bg-sunken/30 p-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="type-label font-medium text-muted-foreground">Failure triage</h3>
          {initialTriage?.updatedAt && (
            <span className="type-meta text-faint">
              Updated {initialTriage.updatedBy ? `by ${initialTriage.updatedBy} ` : ""}
              <Timestamp iso={initialTriage.updatedAt} />
            </span>
          )}
        </div>
        {initialTriage ? (
          <div className="mt-2.5 flex flex-col gap-2">
            <TriageBadge triage={initialTriage} />
            {initialTriage.note?.trim() && (
              <p className="text-sm whitespace-pre-wrap text-foreground">{initialTriage.note.trim()}</p>
            )}
          </div>
        ) : (
          <p className="mt-1.5 type-meta text-muted-foreground">Not triaged yet.</p>
        )}
      </section>
    );
  }

  return (
    <section aria-label="Failure triage" className="rounded-lg border bg-sunken/30 p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="type-label font-medium text-muted-foreground">Failure triage</h3>
        {initialTriage?.updatedAt && (
          <span className="type-meta text-faint">
            Updated {initialTriage.updatedBy ? `by ${initialTriage.updatedBy} ` : ""}
            <Timestamp iso={initialTriage.updatedAt} />
          </span>
        )}
      </div>

      <div className="mt-2.5 flex flex-col gap-3">
        <div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="Triage category">
          {TRIAGE_CATEGORIES.map((item) => {
            const Icon = item.icon;
            const selected = category === item.value;
            return (
              <button
                key={item.value}
                type="button"
                aria-pressed={selected}
                disabled={upsert.isPending}
                onClick={() => setCategory((current) => (current === item.value ? null : item.value))}
                className={cn(
                  "inline-flex items-center gap-1.5 rounded-md border px-2.5 py-1 text-xs font-medium transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50",
                  selected
                    ? cn(item.badgeClass, "ring-1 ring-current/25")
                    : "border-border bg-card text-muted-foreground hover:bg-muted hover:text-foreground",
                )}
              >
                <Icon className="size-3.5 shrink-0" aria-hidden />
                {item.label}
              </button>
            );
          })}
          {category && (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-7 gap-1 px-2 text-xs text-muted-foreground"
              disabled={upsert.isPending}
              onClick={() => setCategory(null)}
            >
              <X className="size-3" /> Unset
            </Button>
          )}
        </div>

        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={`triage-issue-${testId}`} className="type-meta font-medium text-muted-foreground">
              Issue URL
            </label>
            {parsedIssue && (
              <a
                href={trimmedUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1 font-mono type-meta text-link hover:underline"
              >
                {parsedIssue.label}
                <ExternalLink className="size-3" aria-hidden />
              </a>
            )}
          </div>
          <Input
            id={`triage-issue-${testId}`}
            type="url"
            placeholder="https://github.com/org/repo/issues/123"
            value={issueUrl}
            disabled={upsert.isPending}
            aria-invalid={(urlTouched && urlInvalid) || undefined}
            onChange={(event) => setIssueUrl(event.target.value)}
            onBlur={() => setUrlTouched(true)}
            className="h-8 bg-card text-sm"
          />
          {urlTouched && urlInvalid && (
            <p className={cn("type-meta", TEXT.bad)}>Enter a valid http:// or https:// URL, or leave blank.</p>
          )}
        </div>

        <div className="flex flex-col gap-1">
          <div className="flex items-center justify-between gap-2">
            <label htmlFor={`triage-note-${testId}`} className="type-meta font-medium text-muted-foreground">
              Note
            </label>
            {note.length > 0 && (
              <span className="font-mono type-meta text-faint tabular-nums">
                {note.length}/{NOTE_MAX_LENGTH}
              </span>
            )}
          </div>
          <Textarea
            id={`triage-note-${testId}`}
            rows={2}
            maxLength={NOTE_MAX_LENGTH}
            placeholder="Root cause, workaround, or owner…"
            value={note}
            disabled={upsert.isPending}
            onChange={(event) => setNote(event.target.value)}
            className="min-h-16 resize-y bg-card text-sm"
          />
        </div>

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            {hasExisting && (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={upsert.isPending}
                onClick={handleClear}
                className="text-muted-foreground hover:text-foreground"
              >
                Clear
              </Button>
            )}
          </div>
          <Button type="button" size="sm" disabled={upsert.isPending || urlInvalid || !isDirty} onClick={handleSave}>
            {upsert.isPending && <Spinner />}
            Save triage
          </Button>
        </div>
      </div>
    </section>
  );
}
