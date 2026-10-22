import type { Schemas } from "#/api/client";

export type BrowserSession = Schemas["BrowserSession"];

export const OPEN = new Set(["queued", "starting", "active"]);

/** What a session offers, in a word a person reads. */
export function kindLabel(session: BrowserSession): string {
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

/** What the session is for: its name, else what it opened. */
export function sessionTitle(session: BrowserSession): string {
  if (session.name) return session.name;
  if (session.url) {
    try {
      return new URL(session.url).host;
    } catch {
      return session.url;
    }
  }
  return `${kindLabel(session)} session`;
}

/** Who started it and with what. */
export function startedBy(session: BrowserSession): string {
  const who = session.startedBy;
  const name = who.userName ?? (who.apiKeyName ? `API key ${who.apiKeyName}` : "Someone");
  if (who.via === "mcp") return `${name} through ${who.client ?? "an MCP client"}`;
  return name;
}
