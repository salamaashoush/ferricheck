import { defineConfig } from "vite";
import { devtools } from "@tanstack/devtools-vite";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { nitro } from "nitro/vite";

// The development server's proxy to the control plane. A built server
// proxies through `src/server/api-proxy.ts` instead, which reads
// FERRICHECK_API_URL when it starts, so a build is not tied to the control
// plane it was made next to.
const api = process.env.FERRICHECK_API_URL ?? "http://localhost:8080";

// What the built server proxies to the control plane: the API, the event
// stream, heartbeat pings, MCP and the OAuth metadata MCP clients discover
// at this origin.
const proxied = [
  "/api/**",
  "/ping/**",
  "/trace/**",
  "/mcp",
  "/.well-known/oauth-protected-resource",
  "/.well-known/oauth-protected-resource/**",
  "/.well-known/oauth-authorization-server",
  "/.well-known/oauth-authorization-server/**",
];

export default defineConfig(({ command }) => ({
  resolve: { tsconfigPaths: true },
  server: {
    port: 3000,
    proxy: {
      "/api": { target: api, changeOrigin: false },
      // A recording's live socket, at a path of its own: the built server's
      // proxy for /api cannot carry a WebSocket (see the relay below).
      "/sockets/recordings": {
        target: api,
        ws: true,
        rewrite: (path) => path.replace(/^\/sockets\/recordings\/([^/]+)\/([^/?]+)/, "/api/v1/orgs/$1/recordings/$2/socket"),
      },
      // A session's live view, and a cdp session's DevTools endpoint.
      "/sockets/sessions": {
        target: api,
        ws: true,
        rewrite: (path) =>
          path.replace(
            /^\/sockets\/sessions\/([^/]+)\/([^/?]+)(\/cdp)?/,
            (_, org: string, id: string, cdp?: string) => `/api/v1/orgs/${org}/sessions/${id}/${cdp ? "cdp" : "socket"}`,
          ),
      },
      "/ping": { target: api },
      "/mcp": { target: api },
      "/trace": { target: api },
      "/.well-known/oauth-": { target: api },
    },
  },
  plugins: [
    devtools(),
    nitro({
      // The image runs the server on Bun, and a WebSocket needs the server
      // adapter of the runtime that serves it.
      preset: "bun",
      // The API proxy is fetch-based and cannot carry a WebSocket, so the
      // built server relays session sockets itself, outside /api. Only there:
      // in development the dev server's proxy above carries them, and a
      // second upgrade handler would answer the handshake twice.
      features: { websocket: command === "build" },
      plugins: command === "build" ? ["./src/server/require-api-target.ts"] : [],
      handlers:
        command === "build"
          ? [
              ...proxied.map((route) => ({ route, handler: "./src/server/api-proxy.ts" })),
              { route: "/sockets/recordings/:org/:id", handler: "./src/server/session-socket.ts" },
              { route: "/sockets/sessions/:org/:id", handler: "./src/server/session-socket.ts" },
              { route: "/sockets/sessions/:org/:id/cdp", handler: "./src/server/session-socket.ts" },
            ]
          : [],
    }),
    tailwindcss(),
    tanstackStart(),
    viteReact(),
  ],
}));
