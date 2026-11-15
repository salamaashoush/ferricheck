import type { Schemas } from "#/api/client";
import { ms, stamp } from "#/lib/format";

export type BrowserSession = Schemas["BrowserSession"];
export type SessionAction = Schemas["SessionAction"];

export const OPEN = new Set<BrowserSession["status"]>(["queued", "starting", "live"]);

export const isOpen = (session: BrowserSession) => OPEN.has(session.status);

/** Whether the reader may do `action` with the session now, as the API says. */
export const may = (session: BrowserSession, action: SessionAction) => session.can.includes(action);

const ENGINES: Partial<Record<BrowserSession["browser"], string>> = { firefox: "Firefox", webkit: "WebKit" };

/** What a session offers, in a word a person reads, and the engine when it is not Chromium. */
export function kindLabel(session: BrowserSession): string {
  const engine = ENGINES[session.browser];
  return engine ? `${offers(session)} on ${engine}` : offers(session);
}

function offers(session: BrowserSession): string {
  if (session.draft) return "AI draft";
  if (session.recorder) return "Recording";
  switch (session.kind) {
    case "cdp":
      return "CDP";
    case "mcp":
      return "MCP";
    default:
      return "Live view";
  }
}

/** What the session is for: its name, else what it opened, else who started it and when. */
export function sessionTitle(session: BrowserSession): string {
  if (session.name) return session.name;
  return defaultTitle({
    mode: kindLabel(session),
    recorder: session.recorder,
    url: session.url,
    who: session.startedBy?.userName ?? session.startedBy?.apiKeyName,
    at: session.createdAt,
  });
}

/** The title of a session nobody named, as the list and the new-session dialog show it. */
export function defaultTitle({
  mode,
  recorder,
  url,
  who,
  at,
}: {
  mode: string;
  recorder: boolean;
  url?: string | null;
  who?: string | null;
  at?: string;
}): string {
  if (url) {
    let host = url;
    try {
      host = new URL(url).host;
    } catch {
      // A URL the server took but this browser cannot read shows as it is.
    }
    return recorder ? `Recording on ${host}` : host;
  }
  return [`${mode} session`, who && ` by ${who}`, at && `, ${stamp(at)}`].filter(Boolean).join("");
}

/** Who started it and with what. */
export function startedBy(session: BrowserSession): string {
  const who = session.startedBy;
  const name = who.userName ?? (who.apiKeyName ? `API key ${who.apiKeyName}` : "Someone");
  if (who.via === "mcp") return `${name} through ${who.client ?? "an MCP client"}`;
  if (who.via === "draft") return `${name}'s AI draft`;
  return name;
}

/** Why an ended session ended, in a few words beside its status. */
export function endedWhy(session: BrowserSession): string | undefined {
  if (!session.endedReason || isOpen(session)) return undefined;
  switch (session.endedReason) {
    case "idle":
      return `idle ${ms(session.idleSeconds * 1000)}`;
    case "time_limit":
      return "time limit";
    case "stopped":
      return session.draft ? "page read" : session.stoppedBy ? `ended by ${session.stoppedBy}` : "ended";
    case "cancelled":
      return session.stoppedBy ? `by ${session.stoppedBy}` : undefined;
    case "runner_lost":
      return "runner lost";
    default:
      return undefined;
  }
}

/** Who is connected now, as the header and the list say it. */
export function clientsText(session: BrowserSession): string | undefined {
  const { viewers = 0, cdp = 0, mcp = 0 } = session.clients;
  const parts = [
    viewers > 0 && `${viewers} watching`,
    cdp > 0 && `${cdp} CDP ${cdp === 1 ? "client" : "clients"}`,
    mcp > 0 && "an MCP client",
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(", ") : undefined;
}
