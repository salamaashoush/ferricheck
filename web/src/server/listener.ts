import { defineServerEntry } from "nitro";

// Nitro's Bun preset calls `resolveServeOptions({ bun: { websocket: ws.websocket } })`,
// which shallow-merges `entryOptions.bun` with `{ websocket: ws.websocket }` and
// strips srvx `plugins` from server entries. That would silently overwrite any
// static `bun.websocket` set below and leave crossws's 30s idle timeout and
// Bun's 16 MiB payload/backpressure defaults in place.
//
// Because `#nitro/virtual/server-entry` imports this module before `Bun.serve`
// runs, wrapping `Bun.serve` once lets us merge our 32 MiB wland WebSocket
// limits into `options.websocket` without losing crossws's handlers.
const WEBSOCKET_OPTIONS = {
  maxPayloadLength: 32 * 1024 * 1024,
  backpressureLimit: 32 * 1024 * 1024,
  idleTimeout: 75,
  perMessageDeflate: false,
} as const;

const PATCHED = Symbol.for("ferricheck.bunServeWebsocketLimits");

type BunServeFn = ((options: Record<string, unknown>) => unknown) & { [PATCHED]?: boolean };
type BunGlobal = { Bun?: { serve?: BunServeFn } };

function applyBunWebsocketLimits() {
  const bun = (globalThis as BunGlobal).Bun;
  if (!bun || typeof bun.serve !== "function" || bun.serve[PATCHED]) return;
  const original = bun.serve;
  const wrapped: BunServeFn = function (this: unknown, options: Record<string, unknown>) {
    if (options && typeof options === "object") {
      const ws = options.websocket;
      if (ws && typeof ws === "object") {
        return original.call(this, {
          ...options,
          websocket: {
            ...(ws as Record<string, unknown>),
            ...WEBSOCKET_OPTIONS,
          },
        });
      }
    }
    return original.call(this, options);
  };
  wrapped[PATCHED] = true;
  bun.serve = wrapped;
}

applyBunWebsocketLimits();

// Bun closes a connection that sends nothing for 10 seconds by default, and a
// request waiting on its response counts as silent. The proxy holds requests
// open as long as the control plane does: a long poll answers after up to 25
// seconds, event streams and MCP calls keep alive every 15. 75 seconds also
// outlasts the 60-second idle timeout load balancers commonly hold, so one in
// front closes an idle connection before this server does, never the reverse.
export default defineServerEntry({
  bun: { idleTimeout: 75 },
});
