import { defineWebSocketHandler } from "nitro";
import { requireApiTarget, sessionTarget } from "./api-target";

// The production server's proxy for /runner and /tunnel is fetch-based and
// cannot carry a WebSocket upgrade, so runner and tunnel agent sockets are
// relayed here instead, one upstream connection per client:
//
// - /tunnel/v1/socket: outbound tunnel agent WebSocket carrying multiplexed TCP
//   streams (authenticated via Bearer tunnel key);
// - /runner/v1/jobs/{job}/tunnel: runner job tunnel WebSocket carrying
//   multiplexed TCP streams (authenticated via Bearer job token);
// - /runner/v1/sessions/{job}/socket: runner browser-session WebSocket carrying
//   live screencast frames and multiplexed CDP/MCP/wland streams (authenticated
//   via Bearer job token).
/** Stateful multiplexed streams may not drop frames silently; disconnect slow peers past 32 MiB instead. */
const MAX_BUFFERED = 32 * 1024 * 1024;
/** Messages sent before the control plane answered, held until it does. */
const MAX_EARLY = 64;

const CONTROL_SOCKET_PATTERNS = [
  /^\/tunnel\/v1\/socket$/,
  /^\/runner\/v1\/jobs\/[^/]+\/tunnel$/,
  /^\/runner\/v1\/sessions\/[^/]+\/socket$/,
];

type Payload = string | Uint8Array<ArrayBuffer>;
type Relay = { upstream: WebSocket; early: Payload[] };

const relays = new Map<string, Relay>();

/** Close codes a peer may not send itself; the relay reports them as an error. */
const reserved = (code: number) => code === 1005 || code === 1006 || code === 1015;

/** Close an upstream socket with `code` when the runtime accepts it (Bun), falling back to a plain close otherwise. */
function closeUpstream(socket: WebSocket, code: number, reason: string) {
  try {
    socket.close(code, reason);
  } catch {
    socket.close();
  }
}

/** Validates and canonicalizes a control-plane WebSocket path, rejecting traversal attempts. */
function targetPath(url: URL): string | undefined {
  let canonical: string;
  try {
    canonical = new URL(url.pathname.replace(/%2f/gi, "/").replace(/%5c/gi, "\\"), "http://_").pathname;
  } catch {
    return undefined;
  }
  if (!CONTROL_SOCKET_PATTERNS.some((pattern) => pattern.test(canonical))) {
    return undefined;
  }
  return `${canonical}${url.search}`;
}

export default defineWebSocketHandler({
  open(peer) {
    const path = targetPath(new URL(peer.request.url));
    if (!path) {
      peer.close(1008, "no such socket");
      return;
    }
    const target = path.startsWith("/runner/v1/sessions/") ? sessionTarget() : requireApiTarget();
    const upstreamUrl = new URL(path, target);
    upstreamUrl.protocol = upstreamUrl.protocol === "https:" ? "wss:" : "ws:";
    const headers: Record<string, string> = {};
    for (const name of ["authorization", "user-agent", "origin", "x-forwarded-for"]) {
      const value = peer.request.headers.get(name);
      if (value) headers[name] = value;
    }
    // Bun and Node both take headers as a second argument, beyond the
    // browser's standard; this directory is typed against Node for that.
    const upstream = new WebSocket(upstreamUrl, { headers });
    upstream.binaryType = "arraybuffer";
    const relay: Relay = { upstream, early: [] };
    relays.set(peer.id, relay);
    upstream.addEventListener("open", () => {
      for (const message of relay.early) upstream.send(message);
      relay.early = [];
    });
    upstream.addEventListener("message", (event) => {
      if (peer.bufferedAmount > MAX_BUFFERED) {
        relays.delete(peer.id);
        peer.close(1013, "the peer is not reading fast enough");
        closeUpstream(upstream, 1013, "the peer is not reading fast enough");
        return;
      }
      const data: unknown = event.data;
      if (typeof data === "string") {
        peer.send(data);
      } else if (data instanceof ArrayBuffer) {
        peer.send(new Uint8Array(data));
      }
    });
    upstream.addEventListener("error", () => {
      if (!relays.delete(peer.id)) return;
      peer.close(1011, "upstream socket error");
    });
    upstream.addEventListener("close", (event) => {
      if (!relays.delete(peer.id)) return;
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
