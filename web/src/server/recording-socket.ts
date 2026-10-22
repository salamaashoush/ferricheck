import { defineWebSocketHandler } from "nitro";

// The production server's proxy for /api is fetch-based and cannot carry a
// WebSocket, so a recording's live socket is relayed here instead, from
// /sockets/recordings/{org}/{id} to the API's socket for that recording: one
// connection to the control plane per browser, carrying the browser's
// session cookie and origin, which the control plane checks.
const api = process.env.FERRICHECK_API_URL ?? "http://localhost:8080";

/** Past this much unsent to a slow browser, frames are dropped rather than queued. */
const MAX_BUFFERED = 1024 * 1024;
/** Commands sent before the control plane answered, held until it does. */
const MAX_EARLY = 64;

type Relay = { upstream: WebSocket; early: string[] };

const relays = new Map<string, Relay>();

/** Close codes a peer may not send itself; the relay reports them as an error. */
const reserved = (code: number) => code === 1005 || code === 1006 || code === 1015;

export default defineWebSocketHandler({
  open(peer) {
    const [org = "", id = ""] = new URL(peer.request.url).pathname.split("/").slice(3);
    const target = new URL(`/api/v1/orgs/${encodeURIComponent(org)}/recordings/${encodeURIComponent(id)}/socket`, api);
    target.protocol = target.protocol === "https:" ? "wss:" : "ws:";
    const headers: Record<string, string> = {};
    for (const name of ["cookie", "origin", "user-agent"]) {
      const value = peer.request.headers.get(name);
      if (value) headers[name] = value;
    }
    // Bun and Node both take headers as a second argument, beyond the standard.
    const upstream = new WebSocket(target, { headers } as unknown as string[]);
    upstream.binaryType = "arraybuffer";
    const relay: Relay = { upstream, early: [] };
    relays.set(peer.id, relay);
    upstream.addEventListener("open", () => {
      for (const message of relay.early) upstream.send(message);
      relay.early = [];
    });
    upstream.addEventListener("message", (event: MessageEvent<string | ArrayBuffer>) => {
      if (typeof event.data === "string") peer.send(event.data);
      else if (peer.bufferedAmount <= MAX_BUFFERED) peer.send(new Uint8Array(event.data));
    });
    upstream.addEventListener("close", (event) => {
      relays.delete(peer.id);
      peer.close(reserved(event.code) ? 1011 : event.code, event.reason);
    });
  },
  message(peer, message) {
    const relay = relays.get(peer.id);
    if (!relay) return;
    const text = message.text();
    if (relay.upstream.readyState === WebSocket.OPEN) relay.upstream.send(text);
    else if (relay.upstream.readyState === WebSocket.CONNECTING && relay.early.length < MAX_EARLY)
      relay.early.push(text);
  },
  close(peer) {
    const relay = relays.get(peer.id);
    relays.delete(peer.id);
    relay?.upstream.close();
  },
});
