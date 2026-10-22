import { defineConfig } from "vite";
import { devtools } from "@tanstack/devtools-vite";
import { tanstackStart } from "@tanstack/react-start/plugin/vite";
import viteReact from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { nitro } from "nitro/vite";

// The control plane. The browser only ever talks to this app's origin; the
// API, the event stream, heartbeat pings and MCP are proxied through, so session
// cookies stay first-party and no CORS is needed. MCP clients discover OAuth at
// this origin too, through the well-known metadata documents.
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
      "/.well-known/oauth-": { target: api },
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
      // fetch follows redirects by default, which would answer a sign-in's
      // or an OAuth authorization's 303 with the page it points at and
      // drop the cookies it sets; the browser has to follow them itself.
      routeRules: {
        "/api/**": {
          proxy: { to: `${api}/api/**`, filterHeaders: ["accept-encoding"], fetchOptions: { redirect: "manual" } },
        },
        "/ping/**": { proxy: { to: `${api}/ping/**`, filterHeaders: ["accept-encoding"] } },
        // h3's proxy drops Accept unless told to forward it, and an MCP server
        // refuses a request that does not accept both JSON and event streams.
        "/mcp": { proxy: { to: `${api}/mcp`, filterHeaders: ["accept-encoding"], forwardHeaders: ["accept"] } },
        "/trace/**": { proxy: { to: `${api}/trace/**`, filterHeaders: ["accept-encoding"] } },
        "/.well-known/oauth-protected-resource": {
          proxy: { to: `${api}/.well-known/oauth-protected-resource`, filterHeaders: ["accept-encoding"] },
        },
        "/.well-known/oauth-protected-resource/**": {
          proxy: { to: `${api}/.well-known/oauth-protected-resource/**`, filterHeaders: ["accept-encoding"] },
        },
        "/.well-known/oauth-authorization-server": {
          proxy: { to: `${api}/.well-known/oauth-authorization-server`, filterHeaders: ["accept-encoding"] },
        },
        "/.well-known/oauth-authorization-server/**": {
          proxy: { to: `${api}/.well-known/oauth-authorization-server/**`, filterHeaders: ["accept-encoding"] },
        },
      },
    }),
    tailwindcss(),
    tanstackStart(),
    viteReact(),
  ],
});
