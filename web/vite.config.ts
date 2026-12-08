import { defineConfig } from "vite";
import { devtools } from "@tanstack/devtools-vite";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { nitro } from "nitro/vite";
import { docs } from "./src/docs/plugin";

// Where the development server's socket proxy below connects. HTTP goes
// through `src/server/api-proxy.ts` in development and in a build alike,
// which reads FERRICHECK_API_URL when the server starts, so a build is not
// tied to the control plane it was made next to.
const api = process.env.FERRICHECK_API_URL ?? "http://localhost:8080";

// What this server proxies to the control plane: the API, the event stream,
// heartbeat pings, MCP, SCIM 2.0 provisioning, runner & tunnel agent endpoints,
// the CLI's installer, OIDC issuer discovery/JWKS and OAuth metadata clients
// discover at this origin. Registered as nitro handlers rather than in the dev
// server's proxy, which never sees these paths: nitro answers them first.
const proxied = [
  "/api/**",
  "/ping/**",
  "/trace/**",
  "/mcp",
  "/mcp/**",
  "/scim/v2",
  "/scim/v2/**",
  "/runner/**",
  "/tunnel/**",
  "/install.sh",
  "/.well-known/oauth-protected-resource",
  "/.well-known/oauth-protected-resource/**",
  "/.well-known/oauth-authorization-server",
  "/.well-known/oauth-authorization-server/**",
  "/.well-known/openid-configuration",
  "/.well-known/jwks.json",
  "/orgs/:org/projects/:project/.well-known/http-message-signatures-directory",
];

export default defineConfig(({ command }) => ({
  resolve: { tsconfigPaths: true },
  // Vite's dev pre-bundler rewrites package imports in a way that breaks
  // `wland/wland.wasm?url`; let Vite serve wland directly from node_modules.
  optimizeDeps: { exclude: ["wland"] },
  server: {
    port: 3000,
    proxy: {
      // A session's live view, CDP DevTools endpoint, and wland compositor
      // stream, at paths of their own: the built server's proxy for /api cannot
      // carry a WebSocket (see the relay below).
      "/sockets/sessions": {
        target: api,
        ws: true,
        rewrite: (path) =>
          path.replace(
            /^\/sockets\/sessions\/([^/]+)\/([^/]+)\/([^/?]+)(?:\/(cdp|wland))?/,
            (_, org: string, project: string, id: string, endpoint?: string) => {
              const tail = endpoint ?? "socket";
              return `/api/v1/orgs/${org}/projects/${project}/sessions/${id}/${tail}`;
            },
          ),
      },
      // Runner & tunnel agent WebSocket upgrades in dev (`ws: true`).
      "/tunnel": {
        target: api,
        ws: true,
      },
      "/runner": {
        target: api,
        ws: true,
      },
    },
  },
  plugins: [
    devtools(),
    nitro({
      // The image runs the server on Bun, and a WebSocket needs the server
      // adapter of the runtime that serves it.
      preset: "bun",
      // Only server options: it answers no request itself, so each goes on to
      // the routes below and the app's renderer.
      serverEntry: "./src/server/listener.ts",
      // The API proxy is fetch-based and cannot carry a WebSocket, so the
      // built server relays session sockets itself, outside /api. Only there:
      // in development the dev server's proxy above carries them, and a
      // second upgrade handler would answer the handshake twice.
      features: { websocket: command === "build" },
      plugins: [
        ...(command === "build" ? ["./src/server/require-api-target.ts"] : []),
        "./src/server/security-headers.ts",
      ],
      handlers: [
        ...(command === "build"
          ? [
              {
                route: "/tunnel/v1/socket",
                handler: "./src/server/control-socket.ts",
              },
              {
                route: "/runner/v1/jobs/:job/tunnel",
                handler: "./src/server/control-socket.ts",
              },
              {
                route: "/runner/v1/sessions/:job/socket",
                handler: "./src/server/control-socket.ts",
              },
              {
                route: "/sockets/sessions/:org/:project/:id",
                handler: "./src/server/session-socket.ts",
              },
              {
                route: "/sockets/sessions/:org/:project/:id/cdp",
                handler: "./src/server/session-socket.ts",
              },
              {
                route: "/sockets/sessions/:org/:project/:id/wland",
                handler: "./src/server/session-socket.ts",
              },
            ]
          : []),
        ...proxied.map((route) => ({
          route,
          handler: "./src/server/api-proxy.ts",
        })),
      ],
    }),
    tailwindcss(),
    docs(),
    tanstackStart(),
    viteReact(),
  ],
}));
