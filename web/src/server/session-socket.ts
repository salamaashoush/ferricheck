import { defineWebSocketHandler } from "nitro";
import { sessionTarget } from "./api-target";

// The production server's proxy for /api is fetch-based and cannot carry a
// WebSocket, so a session's sockets are relayed here instead, one
// connection to the control plane per client:
//
// - /sockets/sessions/{org}/{project}/{id}: the live view, carrying the
//   browser's session cookie and origin, which the control plane checks;
// - /sockets/sessions/{org}/{project}/{id}/cdp: a session's DevTools
//   endpoint, for a CDP client with a connect URL's token or an API key.
/** Past this much unsent to a slow browser, live view frames are dropped rather than queued (comfortably passes a lossless PNG settle frame while dropping stale motion backlogs). */
const MAX_BUFFERED = 384 * 1024;
/** A CDP client this far behind is let go: its messages may not be dropped, and nothing queues without bound. */
const MAX_CDP_BUFFERED = 16 * 1024 * 1024;
/** Messages sent before the control plane answered, held until it does. */
const MAX_EARLY = 64;

type Payload = string | Uint8Array<ArrayBuffer>;
type Relay = { upstream: WebSocket; early: Payload[]; cdp: boolean };

const relays = new Map<string, Relay>();

/** Close codes a peer may not send itself; the relay reports them as an error. */
const reserved = (code: number) => code === 1005 || code === 1006 || code === 1015;

/** The control plane's socket for a path this server relays. */
function target(url: URL): { path: string; cdp: boolean } | undefined {
  const [kind = "", org = "", project = "", id = "", endpoint] = url.pathname.split("/").slice(2);
  const segment = (value: string) => encodeURIComponent(value);
  const base = `/api/v1/orgs/${segment(org)}/projects/${segment(project)}`;
  if (kind === "sessions" && endpoint === undefined)
    return { path: `${base}/sessions/${segment(id)}/socket${url.search}`, cdp: false };
  if (kind === "sessions" && endpoint === "cdp")
    return { path: `${base}/sessions/${segment(id)}/cdp${url.search}`, cdp: true };
  return undefined;
}

export default defineWebSocketHandler({
  open(peer) {
    const found = target(new URL(peer.request.url));
    if (!found) {
      peer.close(1008, "no such socket");
      return;
    }
    const upstreamUrl = new URL(found.path, sessionTarget());
    upstreamUrl.protocol = upstreamUrl.protocol === "https:" ? "wss:" : "ws:";
    const headers: Record<string, string> = {};
    for (const name of ["cookie", "origin", "user-agent", "authorization"]) {
      const value = peer.request.headers.get(name);
      if (value) headers[name] = value;
    }
    // Bun and Node both take headers as a second argument, beyond the
    // browser's standard; this directory is typed against Node for that.
    const upstream = new WebSocket(upstreamUrl, { headers });
    upstream.binaryType = "arraybuffer";
    const relay: Relay = { upstream, early: [], cdp: found.cdp };
    relays.set(peer.id, relay);
    upstream.addEventListener("open", () => {
      for (const message of relay.early) upstream.send(message);
      relay.early = [];
    });
    upstream.addEventListener("message", (event) => {
      if (relay.cdp && peer.bufferedAmount > MAX_CDP_BUFFERED) {
        peer.close(1013, "the client is not reading fast enough");
        upstream.close();
        return;
      }
      const data: unknown = event.data;
      if (typeof data === "string") {
        peer.send(data);
      } else if (data instanceof ArrayBuffer) {
        if (!relay.cdp && peer.bufferedAmount > MAX_BUFFERED) return;
        peer.send(new Uint8Array(data));
      }
    });
    upstream.addEventListener("close", (event) => {
      relays.delete(peer.id);
      peer.close(reserved(event.code) ? 1011 : event.code, event.reason);
    });
  },
  message(peer, message) {
    const relay = relays.get(peer.id);
    if (!relay) return;
    const payload: Payload =
      typeof message.rawData === "string" ? message.text() : new Uint8Array(message.uint8Array());
    if (relay.upstream.readyState === WebSocket.OPEN) relay.upstream.send(payload);
    else if (relay.upstream.readyState === WebSocket.CONNECTING && relay.early.length < MAX_EARLY)
      relay.early.push(payload);
  },
  close(peer) {
    const relay = relays.get(peer.id);
    relays.delete(peer.id);
    relay?.upstream.close();
  },
});
