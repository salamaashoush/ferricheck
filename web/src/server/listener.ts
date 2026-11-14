import { defineServerEntry } from "nitro";

// Bun closes a connection that sends nothing for 10 seconds by default, and a
// request waiting on its response counts as silent. The proxy holds requests
// open as long as the control plane does: a long poll answers after up to 25
// seconds, event streams and MCP calls keep alive every 15. 75 seconds also
// outlasts the 60-second idle timeout load balancers commonly hold, so one in
// front closes an idle connection before this server does, never the reverse.
export default defineServerEntry({
  bun: { idleTimeout: 75 },
});
