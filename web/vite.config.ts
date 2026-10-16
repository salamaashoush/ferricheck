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
    },
  },
  plugins: [
    devtools(),
    nitro({
      routeRules: {
        "/api/**": { proxy: `${api}/api/**` },
        "/ping/**": { proxy: `${api}/ping/**` },
        "/mcp": { proxy: `${api}/mcp` },
      },
    }),
    tailwindcss(),
    tanstackStart(),
    viteReact(),
  ],
});
