import { ArrowRight, Check, X } from "lucide-react";
import { Disclosure } from "#/components/app/disclosure";
import { cn } from "cn";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { KeyValue } from "#/components/app/key-value";
import { highlightLines } from "#/components/app/code/highlight";
import { Panel } from "#/components/app/page";
import { Redacted, size } from "#/components/app/run/common";
import type { Assertion, Detail, HttpExchange, HttpHop } from "#/components/app/run/types";
import { ms, when } from "#/lib/format";
import { languageOf, prettyJson } from "#/components/app/code/syntax";

const SOURCE: Record<string, string> = {
  status_code: "Status code",
  response_time: "Response time",
  json_body: "JSON body",
  header: "Header",
  body: "Body",
  cert_expiry_days: "Certificate expiry",
};

const COMPARISON: Record<string, string> = {
  less_than: "less than",
  greater_than: "greater than",
  equals: "equals",
  not_equals: "does not equal",
  contains: "contains",
};

function unit(source: string, value: string) {
  return source === "response_time" ? `${value} ms` : source === "cert_expiry_days" ? `${value} days` : value;
}

/** How far a numeric assertion missed by, in its own unit. */
function miss(assertion: Assertion): string | undefined {
  if (assertion.actual == null) return undefined;
  const actual = Number(assertion.actual);
  const target = Number(assertion.target);
  if (assertion.passed || Number.isNaN(actual) || Number.isNaN(target)) return undefined;
  if (assertion.comparison === "less_than") return `${unit(assertion.source, String(actual - target))} over`;
  if (assertion.comparison === "greater_than") return `${unit(assertion.source, String(target - actual))} under`;
  return undefined;
}

export function AssertionTable({ assertions }: { assertions: Assertion[] }) {
  const columns: Column<Assertion>[] = [
    {
      id: "result",
      header: <span className="sr-only">Result</span>,
      width: "w-8",
      cell: (a) =>
        a.passed ? (
          <Check aria-label="Passed" className="size-4 text-ok-foreground" />
        ) : (
          <X aria-label="Failed" className="size-4 text-bad-foreground" />
        ),
    },
    {
      id: "assertion",
      header: "Assertion",
      grow: true,
      cell: (a) => (
        <span className="truncate">
          {SOURCE[a.source] ?? a.source}
          {a.property && <code className="ml-1.5 font-mono type-meta">{a.property}</code>}
          <span className="text-muted-foreground">
            {" "}
            {COMPARISON[a.comparison] ?? a.comparison.replaceAll("_", " ")}
          </span>
        </span>
      ),
    },
    {
      id: "expected",
      header: "Expected",
      width: "w-40",
      hideBelow: "sm",
      cell: (a) => <code className="font-mono type-meta">{unit(a.source, a.target ?? "")}</code>,
    },
    {
      id: "actual",
      header: "Actual",
      width: "w-48",
      cell: (a) => (
        <span className={cn("flex min-w-0 flex-col", !a.passed && "text-bad-foreground")}>
          <code className={cn("truncate font-mono type-meta", !a.passed && "font-medium")}>
            {a.actual == null ? "nothing" : unit(a.source, a.actual)}
          </code>
          {miss(a) && <span className="type-meta">{miss(a)}</span>}
        </span>
      ),
    },
  ];
  return (
    <DataTable label="Assertions" columns={columns} rows={assertions} rowKey={(a) => `${a.source}${a.property}`} />
  );
}

export function Headers({ headers }: { headers: string[][] }) {
  return (
    <dl className="grid grid-cols-[minmax(6rem,40%)_minmax(0,1fr)] gap-x-4 gap-y-0.5 font-mono type-meta">
      {headers.map(([name, value], i) => (
        <div key={i} className="contents">
          <dt className="truncate text-faint">{name}</dt>
          <dd className="min-w-0 break-all">
            <Redacted text={value ?? ""} />
          </dd>
        </div>
      ))}
    </dl>
  );
}

/** The body, highlighted for its content type, with the line a JSON assertion read marked. */
export function Body({ body, contentType, highlight }: { body: string; contentType?: string; highlight?: string }) {
  if (body === "") return <p className="type-meta text-faint">Empty body</p>;
  const key = highlight?.replace(/^\$\./, "");
  const language = languageOf(contentType, body);
  const text = language === "json" ? prettyJson(body) : body;
  const lines = text.split("\n");
  const rendered = highlightLines(text, language);
  return (
    <pre className="max-h-80 overflow-auto rounded-md border bg-sunken py-2 font-mono type-meta leading-5">
      {lines.map((line, i) => (
        <div
          key={i}
          className={cn("px-3 whitespace-pre", key && line.trimStart().startsWith(`"${key}":`) && "bg-info-subtle")}
        >
          {rendered[i]}
        </div>
      ))}
    </pre>
  );
}

export function contentTypeOf(headers: string[][]): string | undefined {
  return headers.find(([name]) => name?.toLowerCase() === "content-type")?.[1];
}

/** What was sent and what came back, side by side where there is room. */
export function Exchange({
  exchange,
  response,
  assertions,
}: {
  exchange: HttpExchange;
  response: NonNullable<Detail["response"]> | null | undefined;
  assertions: Assertion[];
}) {
  const last = exchange.hops.at(-1);
  const asserted = assertions.find((a) => a.source === "json_body")?.property ?? undefined;
  const headers = last?.headers ?? response?.headers ?? [];
  return (
    // Side by side only where the container has room: the same exchange
    // renders in the run page's main column and in the editor's test panel.
    <div className="@container">
      <div className="grid items-start gap-4 @3xl:grid-cols-2">
        <Panel className="flex min-w-0 flex-col gap-3 p-4">
          <h3 className="type-label text-faint">Request</h3>
          <p className="font-mono type-meta break-all">
            <span className="mr-2 font-medium">{exchange.request.method}</span>
            <Redacted text={exchange.request.url} />
          </p>
          <Headers headers={exchange.request.headers} />
          {exchange.request.body ? (
            <Body body={exchange.request.body} contentType={contentTypeOf(exchange.request.headers)} />
          ) : (
            <p className="type-meta text-faint">No body</p>
          )}
        </Panel>
        <Panel className="flex min-w-0 flex-col gap-3 p-4">
          <h3 className="type-label text-faint">Response</h3>
          {last?.status == null ? (
            <p className="text-muted-foreground">No response: {last?.error ?? "the request did not complete."}</p>
          ) : (
            <>
              <p className="font-mono type-meta">
                <span className={cn("font-medium", last.status >= 400 && "text-bad-foreground")}>{last.status}</span>
                <span className="ml-2 text-muted-foreground">
                  {[last.httpVersion, last.remoteAddress, response && size(response.bodyBytes)]
                    .filter(Boolean)
                    .join(", ")}
                </span>
              </p>
              {response && (
                <Body body={response.bodyPreview} contentType={contentTypeOf(headers)} highlight={asserted} />
              )}
              <Disclosure label={`${headers.length} headers`}>
                <Headers headers={headers} />
              </Disclosure>
            </>
          )}
        </Panel>
      </div>
    </div>
  );
}

const HOP_PHASES = [
  { key: "dnsMs", label: "DNS", color: "bg-chart-1" },
  { key: "connectMs", label: "Connect", color: "bg-chart-2" },
  { key: "tlsMs", label: "TLS", color: "bg-chart-3" },
  { key: "firstByteMs", label: "First byte", color: "bg-chart-4" },
  { key: "downloadMs", label: "Download", color: "bg-chart-5" },
] as const;

/**
 * Every request the check made, redirects included, on one time axis, each
 * split into its phases. `reference` marks where earlier runs ended.
 */
export function HopChain({ hops, reference }: { hops: HttpHop[]; reference?: { label: string; ms: number }[] }) {
  const total = Math.max(
    1,
    hops.reduce((sum, hop) => sum + hop.timings.totalMs, 0),
    ...(reference ?? []).map((r) => r.ms),
  );
  const rows: { hop: HttpHop; left: number }[] = [];
  let offset = 0;
  for (const hop of hops) {
    rows.push({ hop, left: offset });
    offset += hop.timings.totalMs;
  }
  return (
    <Panel className="divide-y">
      {rows.map(({ hop, left }, i) => {
        const hopTotal = Math.max(hop.timings.totalMs, 1);
        const failed = hop.status == null || hop.status >= 400;
        return (
          <div key={i} className="grid grid-cols-1 gap-2 px-4 py-3 md:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] md:gap-6">
            <div className="flex min-w-0 flex-col gap-0.5">
              <p className="flex min-w-0 items-center gap-2">
                <span className={cn("font-mono type-meta font-medium", failed && "text-bad-foreground")}>
                  {hop.status ?? "Failed"}
                </span>
                <span className="truncate font-mono type-meta">
                  <Redacted text={hop.url} />
                </span>
              </p>
              {hop.location && (
                <p className="flex min-w-0 items-center gap-1.5 type-meta text-faint">
                  <ArrowRight aria-hidden className="size-3.5 shrink-0" />
                  <span className="truncate">
                    <Redacted text={hop.location} />
                  </span>
                </p>
              )}
              {hop.error ? (
                <p className="type-meta break-words text-bad-foreground">
                  <Redacted text={hop.error} />
                </p>
              ) : (
                <p className="type-meta text-faint">
                  {[hop.httpVersion, hop.remoteAddress].filter(Boolean).join(", ")}
                </p>
              )}
            </div>
            <div className="flex min-w-0 flex-col justify-center gap-1">
              <div className="relative h-3" aria-hidden>
                {(reference ?? []).map((r) => (
                  <span
                    key={r.label}
                    className="absolute -inset-y-1 w-px border-l border-dashed border-border-strong"
                    style={{ left: `${(r.ms / total) * 100}%` }}
                  />
                ))}
                <span
                  className="absolute inset-y-0 flex overflow-hidden rounded-[2px]"
                  style={{ left: `${(left / total) * 100}%`, width: `${(hop.timings.totalMs / total) * 100}%` }}
                >
                  {HOP_PHASES.map((phase) => {
                    const value = hop.timings[phase.key];
                    return value ? (
                      <span
                        key={phase.key}
                        className={cn("h-full", phase.color)}
                        style={{ width: `${(value / hopTotal) * 100}%` }}
                      />
                    ) : null;
                  })}
                </span>
              </div>
              <p className="type-meta text-muted-foreground tabular-nums">
                {HOP_PHASES.filter((p) => hop.timings[p.key] != null)
                  .map((p) => `${p.label} ${ms(hop.timings[p.key])}`)
                  .join(", ")}
                <span className="ml-2 font-medium text-foreground">{ms(hop.timings.totalMs)}</span>
              </p>
            </div>
          </div>
        );
      })}
    </Panel>
  );
}

export function TlsDetails({ tls, now }: { tls: NonNullable<HttpExchange["tls"]>; now: number }) {
  const days = Math.floor((new Date(tls.validTo).getTime() - now) / 86_400_000);
  return (
    <Panel className="p-4">
      <KeyValue
        items={[
          {
            label: "Expires",
            value: (
              <span className={cn(days < 14 && "text-warn-foreground")}>
                {when(tls.validTo)}, {days < 0 ? `${-days} days ago` : `in ${days} days`}
              </span>
            ),
          },
          { label: "Subject", value: <span className="font-mono type-meta break-all">{tls.subject}</span> },
          { label: "Issuer", value: tls.issuer },
          { label: "Names", value: <span className="font-mono type-meta break-all">{tls.names.join(", ")}</span> },
          { label: "Protocol", value: `${tls.protocol}, ${tls.cipher}` },
        ]}
      />
    </Panel>
  );
}
