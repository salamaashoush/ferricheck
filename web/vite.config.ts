import { defineConfig } from "vite";
import { devtools } from "@tanstack/devtools-vite";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { nitro } from "nitro/vite";

// The control plane. The browser only ever talks to this app's origin; the
// API, the event stream, heartbeat pings and MCP are proxied through, so session
// cookies stay first-party and no CORS is needed.
const api = process.env.FERRICHECK_API_URL ?? "http://localhost:8080";

export default defineConfig({
  resolve: { tsconfigPaths: true },
  server: {
    port: 3000,
    proxy: {
      "/api": { target: api, changeOrigin: false },
      "/ping": { target: api },
      "/mcp": { target: api },
      "/trace": { target: api },
    },
  },
  plugins: [
    devtools(),
    nitro({
      // The proxy hands the browser's Accept-Encoding to the control plane
      // but drops the Content-Encoding it gets back, trusting fetch to have
      // decoded the body. Node before 24 cannot decode zstd, which Chrome
      // asks for, so the browser received raw zstd. Without the header,
      // Node asks only for what it can decode.
      routeRules: {
        "/api/**": { proxy: { to: `${api}/api/**`, filterHeaders: ["accept-encoding"] } },
        "/ping/**": { proxy: { to: `${api}/ping/**`, filterHeaders: ["accept-encoding"] } },
        "/mcp": { proxy: { to: `${api}/mcp`, filterHeaders: ["accept-encoding"] } },
        "/trace/**": { proxy: { to: `${api}/trace/**`, filterHeaders: ["accept-encoding"] } },
      },
    }),
    tailwindcss(),
    tanstackStart(),
    viteReact(),
  ],
});
