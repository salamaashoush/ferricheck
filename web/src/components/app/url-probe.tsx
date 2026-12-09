import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useParams } from "@tanstack/react-router";
import { Check, MonitorPlay, Radar, RotateCw, ShieldAlert, ShieldCheck, SlidersHorizontal } from "lucide-react";
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import { toast } from "sonner";
import { cn } from "cn";
import { api, errorMessage, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys, projectLocationsQuery, projectsQuery, watchedJobQuery } from "#/api/queries";
import type { Job } from "#/api/queries";
import { DEFAULT_ACCESSIBILITY_TAGS, stageCheckUrl } from "#/components/app/check-form/values";
import { Modal } from "#/components/app/dialog";
import { InlineAlert } from "#/components/app/inline-alert";
import { ScoreBadge, ScoreRing } from "#/components/app/run/performance";
import { KindIcon, StatusBadge, TEXT, statusLabel } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Skeleton } from "#/components/ui/skeleton";
import { Spinner } from "#/components/ui/spinner";
import { ms } from "#/lib/format";
import { findProject } from "#/lib/projects";

export interface OpenUrlProbeOptions {
  url?: string;
  org?: string;
  project?: string;
  /** Immediately start all 4 probes once opened with a valid URL and location. */
  autoRun?: boolean;
}

type OpenUrlProbeFn = (options?: OpenUrlProbeOptions) => void;

const UrlProbeContext = createContext<OpenUrlProbeFn>(() => {});

/** Opens the instant URL Probe modal from anywhere inside the authenticated app shell. */
export function useUrlProbe(): OpenUrlProbeFn {
  return useContext(UrlProbeContext);
}

/** Provides the instant URL Probe modal for authenticated app routes. */
export function UrlProbeProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const [initial, setInitial] = useState<OpenUrlProbeOptions | undefined>(undefined);

  const openProbe = useCallback<OpenUrlProbeFn>((options) => {
    setInitial(options);
    setOpen(true);
  }, []);

  return (
    <UrlProbeContext.Provider value={openProbe}>
      {children}
      <UrlProbeDialog open={open} onOpenChange={setOpen} initial={initial} />
    </UrlProbeContext.Provider>
  );
}

export const PROBE_KEYS = ["http", "performance", "accessibility", "ssl"] as const;
export type ProbeKey = (typeof PROBE_KEYS)[number];

export interface NormalizedProbeUrl {
  url: string;
  hostname: string;
  port: number;
  isHttps: boolean;
}

export type NormalizeUrlResult = { ok: true; value: NormalizedProbeUrl } | { ok: false; error: string };

const SCHEME_PREFIX = /^[a-zA-Z][a-zA-Z0-9+.-]*:/;
const HTTP_SCHEME = /^https?:\/\//i;
const HOST_PORT_PREFIX = /^[a-zA-Z0-9.-]+:\d+(?:[/?#]|$)/;
const IPV4 = /^\d{1,3}(?:\.\d{1,3}){3}$/;

function validHostname(hostname: string): boolean {
  if (!hostname || hostname.startsWith(".") || hostname.endsWith(".")) return false;
  if (hostname === "localhost") return true;
  if (IPV4.test(hostname)) return true;
  if (hostname.startsWith("[") && hostname.endsWith("]")) return true;
  return hostname.includes(".") && /^[a-zA-Z0-9.-]+$/.test(hostname);
}

/**
 * Validates and normalizes a user-supplied URL for probing.
 * Only `http://` and `https://` are allowed; bare hostnames default to `https://`.
 */
export function normalizeProbeUrl(raw: string): NormalizeUrlResult {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, error: "Enter a URL to probe, such as https://example.com." };
  }
  if (/\s/.test(trimmed)) {
    return { ok: false, error: "Enter a valid http:// or https:// URL without spaces." };
  }

  let candidate: string;
  if (HTTP_SCHEME.test(trimmed)) {
    candidate = trimmed;
  } else if (trimmed.startsWith("//")) {
    candidate = `https:${trimmed}`;
  } else if (SCHEME_PREFIX.test(trimmed)) {
    if (HOST_PORT_PREFIX.test(trimmed)) {
      candidate = `https://${trimmed}`;
    } else {
      return { ok: false, error: "Only http:// and https:// URLs can be probed." };
    }
  } else {
    candidate = `https://${trimmed}`;
  }

  let parsed: URL;
  try {
    parsed = new URL(candidate);
  } catch {
    return { ok: false, error: "That does not look like a valid web address." };
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return { ok: false, error: "Only http:// and https:// URLs can be probed." };
  }
  if (!validHostname(parsed.hostname)) {
    return { ok: false, error: "Enter a full domain or hostname, such as example.com." };
  }

  const isHttps = parsed.protocol === "https:";
  const port = parsed.port ? Number(parsed.port) : isHttps ? 443 : 80;
  return {
    ok: true,
    value: {
      url: parsed.href,
      hostname: parsed.hostname,
      port,
      isHttps,
    },
  };
}

/**
 * Detects an explicit `http://` or `https://` URL typed or pasted into ⌘K.
 * Returns the normalized URL string, or null when the query is not a URL.
 */
export function detectPastedUrl(query: string): string | null {
  const trimmed = query.trim();
  if (!HTTP_SCHEME.test(trimmed) || /\s/.test(trimmed)) return null;
  const result = normalizeProbeUrl(trimmed);
  return result.ok ? result.value.url : null;
}

export const PROBE_META: Record<ProbeKey, { title: string; subtitle: string; kind: ProbeKey }> = {
  http: {
    title: "HTTP / Latency",
    subtitle: "Status code, total latency, DNS, TLS & TTFB breakdown",
    kind: "http",
  },
  performance: {
    title: "Performance / Lighthouse",
    subtitle: "Lighthouse score and LCP, CLS, INP & TTFB Core Web Vitals",
    kind: "performance",
  },
  accessibility: {
    title: "Accessibility, SEO & Security",
    subtitle: "WCAG 2.1 AA violations plus SEO, Security & Best Practices scores",
    kind: "accessibility",
  },
  ssl: {
    title: "SSL / Certificate",
    subtitle: "TLS certificate validity, days to expiry, issuer & protocol",
    kind: "ssl",
  },
};

const NO_CAPTURE: Schemas["CapturePolicy"] = {
  trace: "never",
  video: "never",
  screenshot: "never",
  har: "never",
};

/** Builds the 4 ephemeral `POST .../checks/test` request bodies for a normalized URL. */
export function buildProbeRequests(
  target: NormalizedProbeUrl,
  locationId: string,
): Record<ProbeKey, Schemas["TestRequest"]> {
  return {
    http: {
      kind: "http",
      config: {
        method: "GET",
        url: target.url,
        followRedirects: true,
        verifyTls: true,
        assertions: [{ source: "status_code", comparison: "less_than", target: "400" }],
      },
      locationId,
      timeoutMs: 15_000,
    },
    performance: {
      kind: "performance",
      config: {
        url: target.url,
        device: "desktop",
        budgets: [
          { metric: "lcp", max: 2500 },
          { metric: "cls", max: 0.1 },
        ],
        capture: NO_CAPTURE,
      },
      locationId,
      timeoutMs: 60_000,
    },
    accessibility: {
      kind: "accessibility",
      config: {
        url: target.url,
        tags: [...DEFAULT_ACCESSIBILITY_TAGS],
        ignoreRules: [],
        maxViolations: { critical: 0, serious: 0, moderate: null, minor: null },
        pageQuality: { seo: null, bestPractices: null },
        capture: NO_CAPTURE,
      },
      locationId,
      timeoutMs: 60_000,
    },
    ssl: {
      kind: "ssl",
      config: {
        host: target.hostname,
        port: target.isHttps ? target.port : 443,
        serverName: null,
        assertions: [{ source: "cert_expiry_days", comparison: "greater_than", target: "14" }],
      },
      locationId,
      timeoutMs: 15_000,
    },
  };
}

/** Builds a persisted `CheckInput` when the user saves a probe card as a real scheduled check. */
export function buildCheckInputFromProbe(
  key: ProbeKey,
  target: NormalizedProbeUrl,
  locationId: string,
): Schemas["CheckInput"] {
  const base = {
    enabled: true,
    locations: [locationId],
    tags: ["probe"],
  };
  switch (key) {
    case "http":
      return {
        ...base,
        name: `${target.hostname} HTTP`,
        kind: "http",
        intervalSeconds: 300,
        timeoutMs: 10_000,
        config: {
          method: "GET",
          url: target.url,
          followRedirects: true,
          verifyTls: true,
          assertions: [
            { source: "status_code", comparison: "less_than", target: "400" },
            ...(target.isHttps
              ? [{ source: "cert_expiry_days" as const, comparison: "greater_than" as const, target: "14" }]
              : []),
          ],
        },
      };
    case "performance":
      return {
        ...base,
        name: `${target.hostname} performance`,
        tags: ["probe", "performance"],
        kind: "performance",
        intervalSeconds: 3600,
        timeoutMs: 60_000,
        config: {
          url: target.url,
          device: "desktop",
          budgets: [
            { metric: "lcp", max: 2500 },
            { metric: "cls", max: 0.1 },
          ],
        },
      };
    case "accessibility":
      return {
        ...base,
        name: `${target.hostname} accessibility & SEO`,
        tags: ["probe", "accessibility"],
        kind: "accessibility",
        intervalSeconds: 3600,
        timeoutMs: 60_000,
        config: {
          url: target.url,
          tags: [...DEFAULT_ACCESSIBILITY_TAGS],
          ignoreRules: [],
          maxViolations: { critical: 0, serious: 0, moderate: null, minor: null },
          pageQuality: { seo: 80, bestPractices: 80 },
        },
      };
    case "ssl":
      return {
        ...base,
        name: `${target.hostname} SSL`,
        tags: ["probe", "tls"],
        kind: "ssl",
        intervalSeconds: 3600,
        timeoutMs: 10_000,
        config: {
          host: target.hostname,
          port: target.isHttps ? target.port : 443,
          serverName: null,
          assertions: [{ source: "cert_expiry_days", comparison: "greater_than", target: "14" }],
        },
      };
  }
}

/** Extracts a concise issuer name (`CN` or `O`) from an X.509 subject/issuer string. */
export function extractCertIssuer(issuer: string): string {
  const commonName = /(?:^|,\s*)CN=([^,]+)/i.exec(issuer)?.[1]?.trim();
  if (commonName) return commonName;
  const org = /(?:^|,\s*)O=([^,]+)/i.exec(issuer)?.[1]?.trim();
  if (org) return org;
  return issuer.trim() || "Unknown issuer";
}

/** Whole days until a certificate expires (negative when expired). */
export function daysUntilExpiry(validTo: string, now = Date.now()): number | null {
  const expiresAt = Date.parse(validTo);
  if (Number.isNaN(expiresAt)) return null;
  return Math.floor((expiresAt - now) / 86_400_000);
}

type ProbeSlot = {
  key: ProbeKey;
  starting: boolean;
  jobId?: string;
  startError?: string;
};

const FINISHED_JOB = new Set(["done", "cancelled"]);

function emptySlots(): Record<ProbeKey, ProbeSlot> {
  return {
    http: { key: "http", starting: false },
    performance: { key: "performance", starting: false },
    accessibility: { key: "accessibility", starting: false },
    ssl: { key: "ssl", starting: false },
  };
}

type Report = NonNullable<Job["result"]>;

function MetricCell({ label, value, tone }: { label: string; value: string; tone?: "ok" | "warn" | "bad" }) {
  return (
    <div className="rounded-md border bg-sunken/60 px-2.5 py-1.5">
      <div className="type-meta text-muted-foreground">{label}</div>
      <div className={cn("mt-0.5 font-mono text-xs font-medium tabular-nums", tone ? TEXT[tone] : "text-foreground")}>
        {value}
      </div>
    </div>
  );
}

function HttpCardBody({ report }: { report: Report }) {
  const detail = report.detail ?? {};
  const status = detail.response?.status;
  const timings = detail.timings;
  const statusTone = status == null ? undefined : status < 400 ? "ok" : "bad";
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-baseline justify-between gap-2">
        <div className="flex items-baseline gap-2">
          <span className={cn("font-mono text-xl font-semibold tabular-nums", statusTone ? TEXT[statusTone] : "")}>
            {status ?? "—"}
          </span>
          <span className="type-meta text-muted-foreground">HTTP status</span>
        </div>
        <span className="font-mono text-sm font-medium tabular-nums">{ms(report.durationMs)}</span>
      </div>
      <div className="grid grid-cols-3 gap-2">
        <MetricCell label="DNS" value={timings?.dnsMs != null ? ms(timings.dnsMs) : "—"} />
        <MetricCell label="TLS" value={timings?.tlsMs != null ? ms(timings.tlsMs) : "—"} />
        <MetricCell label="TTFB" value={timings?.firstByteMs != null ? ms(timings.firstByteMs) : "—"} />
      </div>
      {report.error && <p className="type-meta break-words text-bad-foreground">{report.error}</p>}
    </div>
  );
}

function PerformanceCardBody({ report }: { report: Report }) {
  const vitals = report.detail?.webVitals;
  const score = vitals?.score ?? vitals?.observedScore;
  const clsText = vitals?.cls != null ? vitals.cls.toFixed(3) : "—";
  const lcpTone =
    vitals?.lcpMs == null ? undefined : vitals.lcpMs <= 2500 ? "ok" : vitals.lcpMs <= 4000 ? "warn" : "bad";
  const clsTone = vitals?.cls == null ? undefined : vitals.cls <= 0.1 ? "ok" : vitals.cls <= 0.25 ? "warn" : "bad";
  const inpValue = vitals?.inpMs ?? vitals?.fcpMs;
  const inpLabel = vitals?.inpMs != null ? "INP" : "FCP";
  const inpTone =
    vitals?.inpMs != null
      ? vitals.inpMs <= 200
        ? "ok"
        : vitals.inpMs <= 500
          ? "warn"
          : "bad"
      : vitals?.fcpMs != null
        ? vitals.fcpMs <= 1800
          ? "ok"
          : vitals.fcpMs <= 3000
            ? "warn"
            : "bad"
        : undefined;
  const ttfbTone =
    vitals?.ttfbMs == null ? undefined : vitals.ttfbMs <= 800 ? "ok" : vitals.ttfbMs <= 1800 ? "warn" : "bad";

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-3">
        {score != null ? (
          <ScoreRing score={score} label="Performance" size="sm" />
        ) : (
          <div className="flex size-10 shrink-0 items-center justify-center rounded-full border bg-sunken font-mono type-meta text-muted-foreground">
            —
          </div>
        )}
        <div className="grid min-w-0 flex-1 grid-cols-2 gap-1.5">
          <MetricCell label="LCP" value={vitals?.lcpMs != null ? ms(vitals.lcpMs) : "—"} tone={lcpTone} />
          <MetricCell label="CLS" value={clsText} tone={clsTone} />
          <MetricCell label={inpLabel} value={inpValue != null ? ms(inpValue) : "—"} tone={inpTone} />
          <MetricCell label="TTFB" value={vitals?.ttfbMs != null ? ms(vitals.ttfbMs) : "—"} tone={ttfbTone} />
        </div>
      </div>
      {report.error && <p className="type-meta break-words text-bad-foreground">{report.error}</p>}
    </div>
  );
}

function AccessibilityCardBody({ report }: { report: Report }) {
  const audit = report.detail?.accessibility;
  const counts = audit?.counts;
  const totalViolations = counts ? counts.critical + counts.serious + counts.moderate + counts.minor : 0;
  const quality = audit?.pageQuality;
  const scores = [
    quality?.seo != null ? { label: "SEO", score: quality.seo } : null,
    quality?.security != null ? { label: "Security", score: quality.security } : null,
    quality?.bestPractices != null ? { label: "Best practices", score: quality.bestPractices } : null,
  ].filter((item): item is { label: string; score: number } => item !== null);

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-3">
        {audit?.lighthouseScore != null ? (
          <ScoreRing score={audit.lighthouseScore} label="Accessibility" size="sm" />
        ) : null}
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          {counts ? (
            totalViolations === 0 ? (
              <span className="inline-flex items-center gap-1.5 text-sm font-medium text-ok-foreground">
                <Check className="size-4" aria-hidden />0 WCAG violations
              </span>
            ) : (
              <div className="flex flex-wrap gap-x-3 gap-y-0.5 type-meta tabular-nums">
                {counts.critical > 0 && (
                  <span className="font-medium text-bad-foreground">{counts.critical} critical</span>
                )}
                {counts.serious > 0 && (
                  <span className="font-medium text-bad-foreground">{counts.serious} serious</span>
                )}
                {counts.moderate > 0 && <span className="text-warn-foreground">{counts.moderate} moderate</span>}
                {counts.minor > 0 && <span className="text-muted-foreground">{counts.minor} minor</span>}
              </div>
            )
          ) : (
            <span className="type-meta text-muted-foreground">No audit metrics returned</span>
          )}
          <span className="type-meta text-faint">WCAG 2.1 AA</span>
        </div>
      </div>
      {scores.length > 0 && (
        <div className="flex flex-wrap gap-1.5">
          {scores.map((item) => (
            <ScoreBadge key={item.label} label={item.label} score={item.score} />
          ))}
        </div>
      )}
      {report.error && <p className="type-meta break-words text-bad-foreground">{report.error}</p>}
    </div>
  );
}

function SslCardBody({ report }: { report: Report }) {
  const cert = report.detail?.certificate;
  const days = cert ? daysUntilExpiry(cert.validTo) : null;
  const valid = days != null && days > 0;
  const soon = days != null && days > 0 && days <= 14;
  return (
    <div className="flex flex-col gap-3">
      {cert ? (
        <>
          <div className="flex items-center justify-between gap-2">
            <span
              className={cn(
                "inline-flex items-center gap-1.5 text-sm font-medium",
                !valid ? TEXT.bad : soon ? TEXT.warn : TEXT.ok,
              )}
            >
              {valid ? <ShieldCheck className="size-4" aria-hidden /> : <ShieldAlert className="size-4" aria-hidden />}
              {!valid ? "Expired" : soon ? "Expiring soon" : "Valid certificate"}
            </span>
            {days != null && (
              <span className="font-mono text-xs font-medium tabular-nums">
                {days >= 0 ? `${days}d left` : `${Math.abs(days)}d ago`}
              </span>
            )}
          </div>
          <div className="grid grid-cols-2 gap-2">
            <MetricCell label="Issuer" value={extractCertIssuer(cert.issuer)} />
            <MetricCell label="TLS" value={cert.protocol || "—"} />
          </div>
        </>
      ) : (
        <p className="type-meta text-muted-foreground">No TLS certificate details returned.</p>
      )}
      {report.error && <p className="type-meta break-words text-bad-foreground">{report.error}</p>}
    </div>
  );
}

function ProbeCard({
  probeKey,
  slot,
  job,
  locationName,
  selected,
  selectable,
  onToggleSelect,
}: {
  probeKey: ProbeKey;
  slot: ProbeSlot;
  job: Job | undefined;
  locationName: string;
  selected: boolean;
  selectable: boolean;
  onToggleSelect: (checked: boolean) => void;
}) {
  const meta = PROBE_META[probeKey];
  const report = job?.result ?? undefined;
  const running = slot.starting || (Boolean(slot.jobId) && !report && !FINISHED_JOB.has(job?.status ?? "queued"));
  const idle = !slot.starting && !slot.jobId && !slot.startError;

  return (
    <div
      className={cn(
        "flex flex-col gap-3 rounded-lg border bg-card p-4 transition-colors",
        selected && "border-border-strong",
      )}
    >
      <div className="flex items-start justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          {selectable && (
            <Checkbox
              checked={selected}
              onCheckedChange={(checked) => onToggleSelect(checked === true)}
              aria-label={`Select ${meta.title} to save as a check`}
            />
          )}
          <span
            aria-hidden
            className="flex size-7 shrink-0 items-center justify-center rounded-md border bg-sunken text-foreground"
          >
            <KindIcon kind={meta.kind} className="size-3.5" />
          </span>
          <span className="truncate font-medium text-foreground">{meta.title}</span>
        </div>
        <div className="shrink-0">
          {report ? (
            <StatusBadge status={report.status} />
          ) : slot.startError ? (
            <StatusBadge status="error" />
          ) : running ? (
            <span className="inline-flex items-center gap-1.5 rounded-full border bg-sunken px-2 py-0.5 type-meta text-muted-foreground">
              <Spinner className="size-3" />
              {job?.status === "leased" ? "Running" : "Queued"}
            </span>
          ) : null}
        </div>
      </div>

      {idle ? (
        <p className="type-meta text-muted-foreground">{meta.subtitle}</p>
      ) : running ? (
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-2">
            <Skeleton className="h-6 w-20" />
            <Skeleton className="ml-auto h-4 w-14" />
          </div>
          <div className="grid grid-cols-3 gap-2">
            <Skeleton className="h-11" />
            <Skeleton className="h-11" />
            <Skeleton className="h-11" />
          </div>
          <p className="type-meta text-faint">
            {job?.status === "leased" ? `Running at ${locationName}…` : `Waiting for a runner at ${locationName}…`}
          </p>
        </div>
      ) : slot.startError ? (
        <p className="type-meta break-words text-bad-foreground">{slot.startError}</p>
      ) : report ? (
        probeKey === "http" ? (
          <HttpCardBody report={report} />
        ) : probeKey === "performance" ? (
          <PerformanceCardBody report={report} />
        ) : probeKey === "accessibility" ? (
          <AccessibilityCardBody report={report} />
        ) : (
          <SslCardBody report={report} />
        )
      ) : (
        <p className="type-meta text-muted-foreground">Probe cancelled before completing.</p>
      )}
    </div>
  );
}

export function UrlProbeDialog({
  open,
  onOpenChange,
  initial,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  initial?: OpenUrlProbeOptions;
}) {
  const params = useParams({ strict: false }) as { org?: string; project?: string };
  const org = initial?.org ?? params.org ?? "";
  const project = initial?.project ?? params.project ?? "";
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const projectsResult = useQuery({
    ...projectsQuery(org),
    enabled: open && Boolean(org),
  });
  const currentProject = findProject(projectsResult.data ?? [], project);
  const canEdit = Boolean(org && project && currentProject?.can.includes("checks.edit"));
  const canSession = Boolean(org && project && currentProject?.can.includes("sessions.run"));

  const locationsQuery = useQuery({
    ...projectLocationsQuery(org, project),
    enabled: open && Boolean(org && project),
  });
  const locations = useMemo(() => locationsQuery.data ?? [], [locationsQuery.data]);
  const defaultLocation = useMemo(
    () => locations.find((l) => l.status === "online")?.id ?? locations[0]?.id ?? "",
    [locations],
  );

  const [urlInput, setUrlInput] = useState("");
  const [locationId, setLocationId] = useState("");
  const [formError, setFormError] = useState<string>();
  const [probed, setProbed] = useState<NormalizedProbeUrl | null>(null);
  const [slots, setSlots] = useState<Record<ProbeKey, ProbeSlot>>(emptySlots);
  const [selected, setSelected] = useState<Record<ProbeKey, boolean>>({
    http: false,
    performance: false,
    accessibility: false,
    ssl: false,
  });
  const [touchedSelection, setTouchedSelection] = useState<Partial<Record<ProbeKey, boolean>>>({});
  const [saving, setSaving] = useState(false);
  const [openingSession, setOpeningSession] = useState(false);
  const runIdRef = useRef(0);
  const autoRanRef = useRef(false);

  const effectiveLocationId = locations.some((l) => l.id === locationId) ? locationId : defaultLocation;
  const activeLocationName = locations.find((l) => l.id === effectiveLocationId)?.name ?? "runner";

  useEffect(() => {
    setLocationId("");
  }, [org, project]);

  const jobQueries = useQueries({
    queries: PROBE_KEYS.map((key) => ({
      ...watchedJobQuery(org, project, slots[key].jobId ?? ""),
      enabled: open && Boolean(org && project && slots[key].jobId),
    })),
  });

  const jobsByKey: Record<ProbeKey, Job | undefined> = {
    http: jobQueries[0]?.data,
    performance: jobQueries[1]?.data,
    accessibility: jobQueries[2]?.data,
    ssl: jobQueries[3]?.data,
  };

  const anyStarting = PROBE_KEYS.some((key) => slots[key].starting);
  const anyRunning =
    anyStarting ||
    PROBE_KEYS.some((key) => {
      const slot = slots[key];
      const job = jobsByKey[key];
      return Boolean(slot.jobId) && !job?.result && !FINISHED_JOB.has(job?.status ?? "queued");
    });
  const finishedKeys = PROBE_KEYS.filter((key) => Boolean(jobsByKey[key]?.result));
  const selectedKeys = finishedKeys.filter((key) => selected[key]);

  // Reset modal state cleanly when opened with new initial options, and invalidate in-flight probes on close/unmount.
  useEffect(() => {
    if (!open) {
      runIdRef.current += 1;
      autoRanRef.current = false;
      return () => {
        runIdRef.current += 1;
      };
    }
    runIdRef.current += 1;
    setUrlInput(initial?.url ?? "");
    setFormError(undefined);
    setProbed(null);
    setSlots(emptySlots());
    setSelected({ http: false, performance: false, accessibility: false, ssl: false });
    setTouchedSelection({});
    autoRanRef.current = false;
    return () => {
      runIdRef.current += 1;
    };
  }, [open, initial]);

  // Auto-check passing probes as they complete unless the user already toggled that card.
  const httpStatus = jobsByKey.http?.result?.status;
  const performanceStatus = jobsByKey.performance?.result?.status;
  const accessibilityStatus = jobsByKey.accessibility?.result?.status;
  const sslStatus = jobsByKey.ssl?.result?.status;
  useEffect(() => {
    const statuses: Record<ProbeKey, string | undefined> = {
      http: httpStatus,
      performance: performanceStatus,
      accessibility: accessibilityStatus,
      ssl: sslStatus,
    };
    setSelected((prev) => {
      let changed = false;
      const next = { ...prev };
      for (const key of PROBE_KEYS) {
        if (touchedSelection[key]) continue;
        const status = statuses[key];
        if (!status) continue;
        const passed = status === "passed" || status === "degraded";
        if (next[key] !== passed) {
          next[key] = passed;
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, [httpStatus, performanceStatus, accessibilityStatus, sslStatus, touchedSelection]);

  const runProbes = useCallback(
    async (rawUrl: string, targetLocation: string) => {
      setFormError(undefined);
      if (!org || !project) {
        setFormError("Open a project first to probe a URL.");
        return;
      }
      const normalized = normalizeProbeUrl(rawUrl);
      if (!normalized.ok) {
        setFormError(normalized.error);
        return;
      }
      if (!targetLocation) {
        setFormError("No location is available for this project yet.");
        return;
      }

      const currentRun = ++runIdRef.current;
      setUrlInput(normalized.value.url);
      setProbed(normalized.value);
      setSelected({ http: false, performance: false, accessibility: false, ssl: false });
      setTouchedSelection({});
      setSlots({
        http: { key: "http", starting: true },
        performance: { key: "performance", starting: true },
        accessibility: { key: "accessibility", starting: true },
        ssl: { key: "ssl", starting: true },
      });

      const requests = buildProbeRequests(normalized.value, targetLocation);
      const settled = await Promise.allSettled(
        PROBE_KEYS.map(async (key) => {
          const created = await unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/checks/test", {
              params: { path: { org, project } },
              body: requests[key],
            }),
          );
          return { key, jobId: created.id };
        }),
      );

      if (runIdRef.current !== currentRun) return;

      const nextSlots = emptySlots();
      settled.forEach((outcome, index) => {
        const key = PROBE_KEYS[index]!;
        if (outcome.status === "fulfilled") {
          nextSlots[key] = { key, starting: false, jobId: outcome.value.jobId };
        } else {
          nextSlots[key] = { key, starting: false, startError: errorMessage(outcome.reason) };
        }
      });
      setSlots(nextSlots);
    },
    [org, project],
  );

  // Auto-run when opened from ⌘K pasted URL once locations finish loading.
  useEffect(() => {
    if (!open || !initial?.autoRun || !initial.url || autoRanRef.current) return;
    if (!effectiveLocationId) return;
    autoRanRef.current = true;
    void runProbes(initial.url, effectiveLocationId);
  }, [open, initial, effectiveLocationId, runProbes]);

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void runProbes(urlInput, effectiveLocationId);
  };

  const handleSaveChecks = async () => {
    if (!probed || !effectiveLocationId || selectedKeys.length === 0 || saving) return;
    const keysToSave = [...selectedKeys];
    setSaving(true);
    try {
      const results = await Promise.allSettled(
        keysToSave.map((key) =>
          unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/checks", {
              params: { path: { org, project } },
              body: buildCheckInputFromProbe(key, probed, effectiveLocationId),
            }),
          ),
        ),
      );
      const created: Schemas["Check"][] = [];
      const succeededKeys: ProbeKey[] = [];
      const failed: PromiseRejectedResult[] = [];
      results.forEach((result, index) => {
        if (result.status === "fulfilled") {
          created.push(result.value);
          succeededKeys.push(keysToSave[index]!);
        } else {
          failed.push(result);
        }
      });

      await Promise.all([
        queryClient.invalidateQueries({ queryKey: keys.checks(org) }),
        queryClient.invalidateQueries({ queryKey: [...keys.org(org), "overview"] }),
      ]);

      if (created.length > 0 && failed.length === 0) {
        toast.success(
          created.length === 1
            ? `Created check "${created[0]!.name}"`
            : `Created ${created.length} checks for ${probed.hostname}`,
        );
        onOpenChange(false);
        if (created.length === 1) {
          await navigate({
            to: "/$org/$project/checks/$checkId",
            params: { org, project, checkId: created[0]!.id },
          });
        } else {
          await navigate({ to: "/$org/$project/checks", params: { org, project } });
        }
      } else if (created.length > 0) {
        setSelected((prev) => {
          const next = { ...prev };
          for (const key of succeededKeys) {
            next[key] = false;
          }
          return next;
        });
        setTouchedSelection((prev) => {
          const next = { ...prev };
          for (const key of succeededKeys) {
            next[key] = true;
          }
          return next;
        });
        toast.warning(`Created ${created.length} of ${keysToSave.length} checks (${errorMessage(failed[0]!.reason)})`);
      } else if (failed.length > 0) {
        toast.error(`Could not create checks: ${errorMessage(failed[0]!.reason)}`);
      }
    } finally {
      setSaving(false);
    }
  };

  const handleCustomize = () => {
    if (!org || !project) return;
    const candidate =
      probed?.url ??
      (normalizeProbeUrl(urlInput).ok
        ? (normalizeProbeUrl(urlInput) as { ok: true; value: NormalizedProbeUrl }).value.url
        : null);
    if (candidate) stageCheckUrl(candidate);
    onOpenChange(false);
    void navigate({
      to: "/$org/$project/checks/new",
      params: { org, project },
      search: { kind: "http" },
    });
  };

  const handleOpenLiveBrowser = async () => {
    if (!org || !project || !probed || openingSession) return;
    if (!effectiveLocationId) {
      onOpenChange(false);
      await navigate({ to: "/$org/$project/sessions", params: { org, project }, search: { create: true } });
      return;
    }
    setOpeningSession(true);
    try {
      const session = await unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/sessions", {
          params: { path: { org, project } },
          body: {
            locationId: effectiveLocationId,
            kind: "ferridriver",
            browser: "chromium",
            recorder: false,
            name: probed.hostname,
            url: probed.url,
          },
        }),
      );
      await queryClient.invalidateQueries({ queryKey: keys.sessions(org) });
      onOpenChange(false);
      await navigate({
        to: "/$org/$project/sessions/$sessionId",
        params: { org, project, sessionId: session.id },
      });
    } catch (cause) {
      toast.error(`Could not open live browser: ${errorMessage(cause)}`);
    } finally {
      setOpeningSession(false);
    }
  };

  const footer = (
    <div className="flex w-full flex-wrap items-center justify-between gap-2">
      <div className="flex flex-wrap items-center gap-2">
        {probed && canEdit && (
          <Button type="button" variant="outline" size="sm" onClick={handleCustomize}>
            <SlidersHorizontal /> Customize
          </Button>
        )}
        {probed && canSession && (
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={openingSession}
            onClick={() => void handleOpenLiveBrowser()}
          >
            {openingSession ? <Spinner /> : <MonitorPlay />}
            Open in Live Browser
          </Button>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="button" variant="outline" size="sm" onClick={() => onOpenChange(false)}>
          Close
        </Button>
        {canEdit && finishedKeys.length > 0 && (
          <Button
            type="button"
            size="sm"
            disabled={selectedKeys.length === 0 || saving}
            onClick={() => void handleSaveChecks()}
          >
            {saving && <Spinner />}
            {selectedKeys.length === 0
              ? "Save as Check(s)"
              : selectedKeys.length === 1
                ? "Save 1 Check"
                : `Save ${selectedKeys.length} Checks`}
          </Button>
        )}
      </div>
    </div>
  );

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      size="xl"
      title={
        <span className="inline-flex items-center gap-2">
          <Radar className="size-4 text-muted-foreground" aria-hidden />
          Probe any URL
        </span>
      }
      description="Run 4 parallel ephemeral checks—HTTP latency, Lighthouse performance, WCAG/SEO/Security, and SSL—without saving anything to the project."
      footer={footer}
    >
      <form onSubmit={handleSubmit} noValidate className="flex flex-col gap-2 sm:flex-row">
        <Input
          aria-label="URL to probe"
          placeholder="https://example.com"
          value={urlInput}
          onChange={(event) => {
            setUrlInput(event.target.value);
            if (formError) setFormError(undefined);
          }}
          autoFocus
          autoComplete="off"
          spellCheck={false}
          className="flex-1 font-mono text-xs"
        />
        <Select
          value={effectiveLocationId}
          onValueChange={setLocationId}
          disabled={locations.length === 0 || locationsQuery.isPending}
        >
          <SelectTrigger aria-label="Probe location" className="w-full sm:w-48">
            <SelectValue placeholder={locationsQuery.isPending ? "Loading locations…" : "Location"} />
          </SelectTrigger>
          <SelectContent>
            {locations.map((location) => (
              <SelectItem key={location.id} value={location.id}>
                <span className="inline-flex items-center gap-1.5">
                  <span
                    aria-hidden
                    className={cn("size-1.5 rounded-full", location.status === "online" ? "bg-ok" : "bg-neutral")}
                  />
                  <span>{location.name}</span>
                  {location.status !== "online" && (
                    <span className="type-meta text-muted-foreground">
                      ({statusLabel(location.status).toLowerCase()})
                    </span>
                  )}
                </span>
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button type="submit" disabled={!urlInput.trim() || !effectiveLocationId || anyRunning}>
          {anyRunning ? <Spinner /> : probed ? <RotateCw /> : <Radar />}
          {probed ? "Probe again" : "Probe now"}
        </Button>
      </form>

      {formError && (
        <InlineAlert tone="bad" title="Cannot probe URL">
          {formError}
        </InlineAlert>
      )}

      {!org || !project ? (
        <InlineAlert tone="info" title="Select a project">
          Open a project before running an instant URL probe.
        </InlineAlert>
      ) : (
        <div className="grid gap-3 sm:grid-cols-2">
          {PROBE_KEYS.map((key) => (
            <ProbeCard
              key={key}
              probeKey={key}
              slot={slots[key]}
              job={jobsByKey[key]}
              locationName={activeLocationName}
              selected={selected[key]}
              selectable={canEdit && Boolean(jobsByKey[key]?.result)}
              onToggleSelect={(checked) => {
                setTouchedSelection((prev) => ({ ...prev, [key]: true }));
                setSelected((prev) => ({ ...prev, [key]: checked }));
              }}
            />
          ))}
        </div>
      )}
    </Modal>
  );
}
