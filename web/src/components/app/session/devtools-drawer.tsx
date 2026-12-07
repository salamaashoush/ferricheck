import { Check, ChevronRight, Copy, Search, Terminal, Trash2, Wifi, X } from "lucide-react";
import { Fragment, memo, useMemo, useState } from "react";
import { cn } from "cn";
import { toast } from "sonner";
import { EmptyState } from "#/components/app/empty-state";
import { Panel } from "#/components/app/page";
import { PHASES, Redacted, size } from "#/components/app/run/common";
import { Headers } from "#/components/app/run/http";
import { buildCurlCommand, isNetworkError, isNetworkPending } from "#/components/app/session/presets";
import type { ConsoleEntry, NetworkEntry } from "#/components/app/session/presets";
import { Button } from "#/components/ui/button";
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput } from "#/components/ui/input-group";
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { count, ms } from "#/lib/format";

type DrawerTab = "console" | "network";
type ConsoleFilter = "all" | "error" | "warn" | "info";

function consoleBucket(level: string): Exclude<ConsoleFilter, "all"> {
  const normalized = level.toLowerCase();
  if (normalized === "error") return "error";
  if (normalized === "warning" || normalized === "warn") return "warn";
  return "info";
}

function consoleLevelBadge(level: string): { label: string; className: string } {
  const normalized = level.toLowerCase();
  if (normalized === "error") {
    return { label: "error", className: "bg-bad-subtle text-bad-foreground" };
  }
  if (normalized === "warning" || normalized === "warn") {
    return { label: "warn", className: "bg-warn-subtle text-warn-foreground" };
  }
  if (normalized === "info") {
    return { label: "info", className: "bg-info-subtle text-info-foreground" };
  }
  return { label: normalized || "log", className: "bg-muted text-muted-foreground" };
}

function statusBadge(entry: NetworkEntry): { label: string; className: string } {
  if (isNetworkPending(entry)) {
    return { label: "pending", className: "bg-muted text-muted-foreground" };
  }
  if (entry.status === 0) {
    return { label: "failed", className: "bg-bad-subtle text-bad-foreground" };
  }
  if (entry.status >= 500) {
    return { label: String(entry.status), className: "bg-bad-subtle text-bad-foreground" };
  }
  if (entry.status >= 400) {
    return { label: String(entry.status), className: "bg-warn-subtle text-warn-foreground" };
  }
  if (entry.status >= 300) {
    return { label: String(entry.status), className: "bg-info-subtle text-info-foreground" };
  }
  return { label: String(entry.status), className: "bg-ok-subtle text-ok-foreground" };
}

type ParsedUrl = { host: string; path: string; pathnameLower: string };

const MAX_PARSED_URLS = 1_000;
const parsedUrlCache = new Map<string, ParsedUrl>();

function splitUrl(raw: string): ParsedUrl {
  const cached = parsedUrlCache.get(raw);
  if (cached) return cached;
  let parsed: ParsedUrl;
  try {
    const url = new URL(raw);
    parsed = {
      host: url.host,
      path: `${url.pathname}${url.search}` || "/",
      pathnameLower: url.pathname.toLowerCase(),
    };
  } catch {
    parsed = { host: "", path: raw, pathnameLower: "" };
  }
  if (parsedUrlCache.size >= MAX_PARSED_URLS) {
    const oldest = parsedUrlCache.keys().next().value;
    if (oldest !== undefined) parsedUrlCache.delete(oldest);
  }
  parsedUrlCache.set(raw, parsed);
  return parsed;
}

function resourceType(entry: NetworkEntry): string {
  const mime = (entry.mimeType ?? "").toLowerCase();
  if (mime.includes("html")) return "Document";
  if (mime.includes("json")) return "Fetch/JSON";
  if (mime.includes("javascript") || mime.includes("ecmascript")) return "Script";
  if (mime.includes("css")) return "Stylesheet";
  if (mime.startsWith("image/")) return "Image";
  if (mime.startsWith("font/") || mime.includes("woff") || mime.includes("ttf")) return "Font";
  if (mime.startsWith("audio/") || mime.startsWith("video/")) return "Media";
  if (mime.includes("xml") || mime.includes("text/plain")) return "XHR";
  const pathname = splitUrl(entry.url).pathnameLower;
  if (pathname) {
    if (pathname.endsWith(".js") || pathname.endsWith(".mjs")) return "Script";
    if (pathname.endsWith(".css")) return "Stylesheet";
    if (/\.(png|jpe?g|gif|webp|svg|ico|avif)$/.test(pathname)) return "Image";
    if (/\.(woff2?|ttf|otf|eot)$/.test(pathname)) return "Font";
  }
  return "Other";
}

function NetworkInspector({ entry }: { entry: NetworkEntry }) {
  const [copiedCurl, setCopiedCurl] = useState(false);
  const reqHeaders = entry.requestHeaders ?? [];
  const resHeaders = entry.responseHeaders ?? [];
  const phases = entry.phases;
  const phaseItems = phases
    ? PHASES.map((phase) => ({
        key: phase.key,
        label: phase.label,
        color: phase.color,
        value: phases[phase.field],
      })).filter((item) => item.value != null && item.value > 0)
    : [];

  const copyCurl = () => {
    const cmd = buildCurlCommand(entry);
    void navigator.clipboard
      .writeText(cmd)
      .then(() => {
        setCopiedCurl(true);
        toast.success("Copied as cURL");
        setTimeout(() => setCopiedCurl(false), 1800);
      })
      .catch(() => {
        toast.error("Could not copy to clipboard");
      });
  };

  return (
    <div className="flex flex-col gap-3 border-t bg-sunken/50 px-4 py-3">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <p className="min-w-0 flex-1 font-mono type-meta break-all text-foreground">
          <span className="mr-2 font-medium">{entry.method}</span>
          <Redacted text={entry.url} />
        </p>
        <Button type="button" variant="outline" size="sm" className="h-7 shrink-0 gap-1.5 px-2.5" onClick={copyCurl}>
          {copiedCurl ? <Check className="size-3.5 text-ok-foreground" /> : <Copy className="size-3.5" />}
          {copiedCurl ? "Copied" : "Copy as cURL"}
        </Button>
      </div>

      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 type-meta text-muted-foreground tabular-nums">
        <span>
          Status:{" "}
          <strong
            className={cn("font-mono font-medium", isNetworkError(entry) ? "text-bad-foreground" : "text-foreground")}
          >
            {isNetworkPending(entry) ? "Pending" : entry.status === 0 ? "Failed" : entry.status}
          </strong>
        </span>
        <span>
          Started: <span className="text-foreground">+{ms(entry.startMs)}</span>
        </span>
        <span>
          Duration: <span className="text-foreground">{entry.durationMs > 0 ? ms(entry.durationMs) : "—"}</span>
        </span>
        {entry.sizeBytes != null && (
          <span>
            Size: <span className="text-foreground">{size(entry.sizeBytes)}</span>
          </span>
        )}
        {entry.mimeType && (
          <span>
            MIME: <span className="font-mono text-foreground">{entry.mimeType}</span>
          </span>
        )}
        {entry.protocol && (
          <span>
            Protocol: <span className="font-mono text-foreground">{entry.protocol}</span>
          </span>
        )}
        {entry.serverIp && (
          <span>
            Server IP: <span className="font-mono text-foreground">{entry.serverIp}</span>
          </span>
        )}
      </div>

      {entry.failure && (
        <p className="rounded-md bg-bad-subtle px-2.5 py-1.5 font-mono type-meta break-words text-bad-foreground">
          <Redacted text={entry.failure} />
        </p>
      )}

      {phaseItems.length > 0 && (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 type-meta text-muted-foreground tabular-nums">
          {phaseItems.map((phase) => (
            <span key={phase.key} className="inline-flex items-center gap-1.5">
              <span aria-hidden className={cn("size-2 rounded-[2px]", phase.color)} />
              <span>{phase.label}:</span>
              <span className="font-mono text-foreground">{ms(phase.value)}</span>
            </span>
          ))}
        </div>
      )}

      {(reqHeaders.length > 0 || resHeaders.length > 0) && (
        <div className="grid gap-3 md:grid-cols-2">
          <Panel className="flex min-w-0 flex-col gap-1.5 p-2.5">
            <h4 className="type-label text-faint">Request headers ({reqHeaders.length})</h4>
            {reqHeaders.length > 0 ? (
              <Headers headers={reqHeaders} />
            ) : (
              <p className="type-meta text-faint">No request headers captured.</p>
            )}
          </Panel>
          <Panel className="flex min-w-0 flex-col gap-1.5 p-2.5">
            <h4 className="type-label text-faint">Response headers ({resHeaders.length})</h4>
            {resHeaders.length > 0 ? (
              <Headers headers={resHeaders} />
            ) : (
              <p className="type-meta text-faint">No response headers captured.</p>
            )}
          </Panel>
        </div>
      )}
    </div>
  );
}

const HEAD_CELL =
  "h-8 bg-sunken px-2.5 type-label text-muted-foreground shadow-[inset_0_-1px_0_var(--border)] first:pl-3 last:pr-3";

const CONSOLE_FILTERS: readonly { value: ConsoleFilter; label: string }[] = [
  { value: "all", label: "All" },
  { value: "error", label: "Error" },
  { value: "warn", label: "Warn" },
  { value: "info", label: "Info/Log" },
];

/**
 * Collapsible live DevTools drawer for an active browser session, streaming
 * console output and network requests from the runner without affecting the
 * live viewport's pointer coordinate mapping.
 */
export const SessionDevtoolsDrawer = memo(function SessionDevtoolsDrawer({
  consoleEntries,
  networkEntries,
  onClearConsole,
  onClearNetwork,
  onClose,
}: {
  consoleEntries: ConsoleEntry[];
  networkEntries: NetworkEntry[];
  onClearConsole: () => void;
  onClearNetwork: () => void;
  onClose?: () => void;
}) {
  const [tab, setTab] = useState<DrawerTab>("console");
  const [consoleFilter, setConsoleFilter] = useState<ConsoleFilter>("all");
  const [consoleQuery, setConsoleQuery] = useState("");
  const [networkQuery, setNetworkQuery] = useState("");
  const [errorsOnly, setErrorsOnly] = useState(false);
  const [selectedRequestId, setSelectedRequestId] = useState<string | null>(null);

  const consoleErrorCount = useMemo(
    () => consoleEntries.filter((entry) => consoleBucket(entry.level) === "error").length,
    [consoleEntries],
  );

  const networkErrorCount = useMemo(
    () => networkEntries.filter((entry) => isNetworkError(entry)).length,
    [networkEntries],
  );

  const filteredConsole = useMemo(() => {
    const q = consoleQuery.trim().toLowerCase();
    return consoleEntries.filter((entry) => {
      if (consoleFilter !== "all" && consoleBucket(entry.level) !== consoleFilter) return false;
      if (!q) return true;
      return (
        entry.text.toLowerCase().includes(q) ||
        entry.level.toLowerCase().includes(q) ||
        (entry.location ?? "").toLowerCase().includes(q)
      );
    });
  }, [consoleEntries, consoleFilter, consoleQuery]);

  const filteredNetwork = useMemo(() => {
    const q = networkQuery.trim().toLowerCase();
    return networkEntries.filter((entry) => {
      if (errorsOnly && !isNetworkError(entry)) return false;
      if (!q) return true;
      const { host, path } = splitUrl(entry.url);
      return (
        entry.url.toLowerCase().includes(q) ||
        host.toLowerCase().includes(q) ||
        path.toLowerCase().includes(q) ||
        entry.method.toLowerCase().includes(q) ||
        (entry.mimeType ?? "").toLowerCase().includes(q) ||
        (entry.failure ?? "").toLowerCase().includes(q) ||
        String(entry.status).includes(q)
      );
    });
  }, [networkEntries, errorsOnly, networkQuery]);

  return (
    <section aria-label="Live DevTools" className="flex flex-col overflow-hidden rounded-lg border bg-card">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b bg-sunken px-2.5 py-1.5">
        <div role="tablist" aria-label="DevTools panels" className="flex items-center gap-1">
          <button
            type="button"
            role="tab"
            id="devtools-tab-console"
            aria-selected={tab === "console"}
            aria-controls="devtools-panel-console"
            onClick={() => setTab("console")}
            className={cn(
              "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 type-meta font-medium transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
              tab === "console" ? "bg-card text-foreground shadow-xs" : "text-muted-foreground hover:text-foreground",
            )}
          >
            <Terminal className="size-3.5" aria-hidden />
            <span>Console</span>
            <span className="rounded-sm bg-muted px-1.5 py-0.2 font-mono text-[11px] text-muted-foreground tabular-nums">
              {count(consoleEntries.length)}
            </span>
            {consoleErrorCount > 0 && (
              <span className="rounded-sm bg-bad-subtle px-1.5 py-0.2 font-mono text-[11px] text-bad-foreground tabular-nums">
                {count(consoleErrorCount)} err
              </span>
            )}
          </button>

          <button
            type="button"
            role="tab"
            id="devtools-tab-network"
            aria-selected={tab === "network"}
            aria-controls="devtools-panel-network"
            onClick={() => setTab("network")}
            className={cn(
              "inline-flex h-7 items-center gap-1.5 rounded-md px-2.5 type-meta font-medium transition-colors focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none",
              tab === "network" ? "bg-card text-foreground shadow-xs" : "text-muted-foreground hover:text-foreground",
            )}
          >
            <Wifi className="size-3.5" aria-hidden />
            <span>Network</span>
            <span className="rounded-sm bg-muted px-1.5 py-0.2 font-mono text-[11px] text-muted-foreground tabular-nums">
              {count(networkEntries.length)}
            </span>
            {networkErrorCount > 0 && (
              <span className="rounded-sm bg-bad-subtle px-1.5 py-0.2 font-mono text-[11px] text-bad-foreground tabular-nums">
                {count(networkErrorCount)} err
              </span>
            )}
          </button>
        </div>

        {onClose && (
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            className="size-7"
            aria-label="Close DevTools"
            title="Close DevTools"
            onClick={onClose}
          >
            <X className="size-3.5" />
          </Button>
        )}
      </div>

      {tab === "console" ? (
        <div
          role="tabpanel"
          id="devtools-panel-console"
          aria-labelledby="devtools-tab-console"
          className="flex flex-col"
        >
          <div className="flex flex-wrap items-center gap-2 border-b px-2.5 py-1.5">
            <div role="group" aria-label="Filter console by level" className="flex items-center gap-1">
              {CONSOLE_FILTERS.map((chip) => {
                const active = consoleFilter === chip.value;
                return (
                  <Button
                    key={chip.value}
                    type="button"
                    variant={active ? "secondary" : "ghost"}
                    size="sm"
                    aria-pressed={active}
                    className={cn("h-6 px-2 text-xs", active && "font-medium")}
                    onClick={() => setConsoleFilter(chip.value)}
                  >
                    {chip.label}
                  </Button>
                );
              })}
            </div>
            <InputGroup className="h-7 min-w-40 flex-1 sm:max-w-64">
              <InputGroupAddon>
                <Search className="size-3.5" />
              </InputGroupAddon>
              <InputGroupInput
                aria-label="Filter console output"
                placeholder="Filter messages…"
                value={consoleQuery}
                onChange={(event) => setConsoleQuery(event.target.value)}
                onKeyDown={(event) => event.key === "Escape" && setConsoleQuery("")}
              />
              {consoleQuery && (
                <InputGroupAddon align="inline-end">
                  <InputGroupButton
                    size="icon-xs"
                    aria-label="Clear console filter"
                    onClick={() => setConsoleQuery("")}
                  >
                    <X />
                  </InputGroupButton>
                </InputGroupAddon>
              )}
            </InputGroup>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="ml-auto h-7 gap-1.5 px-2 text-xs"
              disabled={consoleEntries.length === 0}
              onClick={onClearConsole}
            >
              <Trash2 className="size-3.5" />
              Clear
            </Button>
          </div>

          <div className="max-h-72 overflow-auto">
            {filteredConsole.length === 0 ? (
              <EmptyState
                variant="inline"
                title={consoleEntries.length === 0 ? "No console output yet." : "No matching console entries."}
                description={
                  consoleEntries.length === 0
                    ? "Console messages, warnings and uncaught errors from the live page appear here."
                    : "Try widening the level filter or search query."
                }
              />
            ) : (
              <ul aria-label="Console messages" className="divide-y font-mono type-meta">
                {filteredConsole.map((entry, index) => {
                  const badge = consoleLevelBadge(entry.level);
                  const isError = consoleBucket(entry.level) === "error";
                  return (
                    <li
                      key={`${entry.atMs ?? "x"}-${index}`}
                      className={cn("flex items-baseline gap-2.5 px-3 py-1.5", isError && "bg-bad-subtle/35")}
                    >
                      <span className="w-14 shrink-0 text-right text-faint tabular-nums">
                        {entry.atMs != null ? ms(entry.atMs) : "—"}
                      </span>
                      <span
                        className={cn(
                          "w-12 shrink-0 rounded-sm px-1.5 py-0.5 text-center text-[11px] leading-none font-medium uppercase",
                          badge.className,
                        )}
                      >
                        {badge.label}
                      </span>
                      <span
                        className={cn(
                          "min-w-0 flex-1 break-words whitespace-pre-wrap",
                          isError ? "text-bad-foreground" : "text-foreground",
                        )}
                      >
                        <Redacted text={entry.text} />
                      </span>
                      {entry.location && (
                        <span className="hidden max-w-52 shrink-0 truncate text-faint sm:inline" title={entry.location}>
                          {entry.location}
                        </span>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        </div>
      ) : (
        <div
          role="tabpanel"
          id="devtools-panel-network"
          aria-labelledby="devtools-tab-network"
          className="flex flex-col"
        >
          <div className="flex flex-wrap items-center gap-2 border-b px-2.5 py-1.5">
            <InputGroup className="h-7 min-w-44 flex-1 sm:max-w-72">
              <InputGroupAddon>
                <Search className="size-3.5" />
              </InputGroupAddon>
              <InputGroupInput
                aria-label="Filter network requests"
                placeholder="Filter URL, host, status…"
                value={networkQuery}
                onChange={(event) => setNetworkQuery(event.target.value)}
                onKeyDown={(event) => event.key === "Escape" && setNetworkQuery("")}
              />
              {networkQuery && (
                <InputGroupAddon align="inline-end">
                  <InputGroupButton
                    size="icon-xs"
                    aria-label="Clear network filter"
                    onClick={() => setNetworkQuery("")}
                  >
                    <X />
                  </InputGroupButton>
                </InputGroupAddon>
              )}
            </InputGroup>
            <Button
              type="button"
              variant={errorsOnly ? "secondary" : "outline"}
              size="sm"
              aria-pressed={errorsOnly}
              className={cn("h-7 px-2.5 text-xs", errorsOnly && "font-medium")}
              onClick={() => setErrorsOnly((current) => !current)}
            >
              Errors only
              {networkErrorCount > 0 && (
                <span className="ml-1 rounded-sm bg-bad-subtle px-1 font-mono text-[11px] text-bad-foreground tabular-nums">
                  {count(networkErrorCount)}
                </span>
              )}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="ml-auto h-7 gap-1.5 px-2 text-xs"
              disabled={networkEntries.length === 0}
              onClick={() => {
                setSelectedRequestId(null);
                onClearNetwork();
              }}
            >
              <Trash2 className="size-3.5" />
              Clear
            </Button>
          </div>

          <div className="max-h-80 overflow-auto">
            {filteredNetwork.length === 0 ? (
              <EmptyState
                variant="inline"
                title={networkEntries.length === 0 ? "No network requests yet." : "No matching network requests."}
                description={
                  networkEntries.length === 0
                    ? "HTTP requests made by the browser stream here in real time."
                    : "Try clearing the search query or disabling Errors only."
                }
              />
            ) : (
              <table aria-label="Live network requests" className="w-full caption-bottom text-sm">
                <TableHeader className="[&_tr]:border-b-0">
                  <TableRow className="bg-sunken hover:bg-sunken">
                    <TableHead scope="col" className={cn(HEAD_CELL, "w-7 pr-0")} />
                    <TableHead scope="col" className={cn(HEAD_CELL, "w-16")}>
                      Method
                    </TableHead>
                    <TableHead scope="col" className={cn(HEAD_CELL, "w-20")}>
                      Status
                    </TableHead>
                    <TableHead scope="col" className={HEAD_CELL}>
                      Request
                    </TableHead>
                    <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-24 md:table-cell")}>
                      Type
                    </TableHead>
                    <TableHead scope="col" className={cn(HEAD_CELL, "w-20 text-right")}>
                      Time
                    </TableHead>
                    <TableHead scope="col" className={cn(HEAD_CELL, "hidden w-20 text-right sm:table-cell")}>
                      Size
                    </TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {filteredNetwork.map((entry) => {
                    const open = selectedRequestId === entry.id;
                    const badge = statusBadge(entry);
                    const { host, path } = splitUrl(entry.url);
                    return (
                      <Fragment key={entry.id}>
                        <TableRow
                          className={cn("h-8 cursor-pointer", open && "bg-muted/60 hover:bg-muted/60")}
                          onClick={() => setSelectedRequestId(open ? null : entry.id)}
                        >
                          <TableCell className="w-7 py-0 pr-0 pl-2.5">
                            <button
                              type="button"
                              aria-expanded={open}
                              aria-label={`Inspect ${entry.method} ${path}`}
                              onClick={(event) => {
                                event.stopPropagation();
                                setSelectedRequestId(open ? null : entry.id);
                              }}
                              className="flex size-5 items-center justify-center rounded-sm text-faint hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                            >
                              <ChevronRight className={cn("size-3.5 transition-transform", open && "rotate-90")} />
                            </button>
                          </TableCell>
                          <TableCell className="px-2.5 py-1 font-mono type-meta text-muted-foreground">
                            {entry.method}
                          </TableCell>
                          <TableCell className="px-2.5 py-1">
                            <span
                              className={cn(
                                "inline-flex items-center rounded-sm px-1.5 py-0.5 font-mono text-[11px] leading-none font-medium tabular-nums",
                                badge.className,
                              )}
                            >
                              {badge.label}
                            </span>
                          </TableCell>
                          <TableCell className="w-full max-w-0 min-w-44 px-2.5 py-1">
                            <div className="flex min-w-0 flex-col">
                              <span className="truncate font-mono type-meta text-foreground" title={entry.url}>
                                <Redacted text={path} />
                              </span>
                              <span className="truncate type-meta text-faint">{entry.failure ?? host}</span>
                            </div>
                          </TableCell>
                          <TableCell className="hidden px-2.5 py-1 type-meta text-muted-foreground md:table-cell">
                            {resourceType(entry)}
                          </TableCell>
                          <TableCell className="px-2.5 py-1 text-right font-mono type-meta text-muted-foreground tabular-nums">
                            {entry.durationMs > 0 ? ms(entry.durationMs) : "—"}
                          </TableCell>
                          <TableCell className="hidden px-2.5 py-1 pr-3 text-right font-mono type-meta text-muted-foreground tabular-nums sm:table-cell">
                            {entry.sizeBytes != null ? size(entry.sizeBytes) : "—"}
                          </TableCell>
                        </TableRow>
                        {open && (
                          <TableRow className="hover:bg-transparent">
                            <TableCell colSpan={7} className="p-0">
                              <NetworkInspector entry={entry} />
                            </TableCell>
                          </TableRow>
                        )}
                      </Fragment>
                    );
                  })}
                </TableBody>
              </table>
            )}
          </div>
        </div>
      )}
    </section>
  );
});
