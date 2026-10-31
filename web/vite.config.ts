import { defineConfig } from "vite";
import { devtools } from "@tanstack/devtools-vite";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { nitro } from "nitro/vite";

// Where the development server's socket proxy below connects. HTTP goes
// through `src/server/api-proxy.ts` in development and in a build alike,
// which reads FERRICHECK_API_URL when the server starts, so a build is not
// tied to the control plane it was made next to.
const api = process.env.FERRICHECK_API_URL ?? "http://localhost:8080";

// What this server proxies to the control plane: the API, the event stream,
// heartbeat pings, MCP and the OAuth metadata MCP clients discover at this
// origin. Registered as nitro handlers rather than in the dev server's
// proxy, which never sees these paths: nitro answers them first.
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
      // A recording's live socket, at a path of its own: the built server's
      // proxy for /api cannot carry a WebSocket (see the relay below).
      "/sockets/recordings": {
        target: api,
        ws: true,
        rewrite: (path) =>
          path.replace(
            /^\/sockets\/recordings\/([^/]+)\/([^/]+)\/([^/?]+)/,
            "/api/v1/orgs/$1/projects/$2/recordings/$3/socket",
          ),
      },
      // A session's live view, and a cdp session's DevTools endpoint.
      "/sockets/sessions": {
        target: api,
        ws: true,
        rewrite: (path) =>
          path.replace(
            /^\/sockets\/sessions\/([^/]+)\/([^/]+)\/([^/?]+)(\/cdp)?/,
            (_, org: string, project: string, id: string, cdp?: string) =>
              `/api/v1/orgs/${org}/projects/${project}/sessions/${id}/${cdp ? "cdp" : "socket"}`,
          ),
      },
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
      handlers: [
        ...proxied.map((route) => ({ route, handler: "./src/server/api-proxy.ts" })),
        ...(command === "build"
          ? [
              { route: "/sockets/recordings/:org/:project/:id", handler: "./src/server/session-socket.ts" },
              { route: "/sockets/sessions/:org/:project/:id", handler: "./src/server/session-socket.ts" },
              { route: "/sockets/sessions/:org/:project/:id/cdp", handler: "./src/server/session-socket.ts" },
            ]
          : []),
      ],
    }),
    tailwindcss(),
    tanstackStart(),
    viteReact(),
  ],
}));
