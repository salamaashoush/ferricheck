import { defineHandler, HTTPError } from "nitro";
import { proxyRequest } from "nitro/h3";
import { requireApiTarget } from "./api-target";

// Everything the browser reaches the control plane through. The browser only
// ever talks to this server's origin, so session cookies stay first-party and
// no CORS is needed; MCP clients discover OAuth here too.
type Scope = { path: string; forwardAccept?: boolean; manualRedirects?: boolean };

const SCOPES: Scope[] = [
  // fetch follows redirects by default, which would answer a sign-in's or an
  // OAuth authorization's 303 with the page it points at and drop the
  // cookies it sets; the browser has to follow them itself. A browser
  // session's MCP endpoint is under /api too, and refuses a request that
  // lost its Accept as /mcp does.
  { path: "/api", manualRedirects: true, forwardAccept: true },
  { path: "/ping" },
  { path: "/trace" },
  // The CLI's installer, which each control plane serves for its own version.
  { path: "/install.sh" },
  // h3 drops Accept unless told to forward it, and an MCP server refuses a
  // request that does not accept both JSON and event streams.
  { path: "/mcp", forwardAccept: true },
  // SCIM 2.0 provisioning (Okta, Entra ID) negotiates application/scim+json.
  { path: "/scim/v2", forwardAccept: true },
  // Private-location runners and tunnel agents connecting through the web edge.
  { path: "/runner" },
  { path: "/tunnel" },
  { path: "/.well-known/oauth-protected-resource" },
  { path: "/.well-known/oauth-authorization-server" },
  // OIDC issuer discovery and JWKS for secret-store workload identity federation.
  { path: "/.well-known/openid-configuration" },
  { path: "/.well-known/jwks.json" },
];

// Public RFC 9421 Web Bot Auth key directory served directly by the control
// plane at `/orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory`.
const BOT_AUTH_DIRECTORY_RE = /^\/orgs\/[^/]+\/projects\/[^/]+\/\.well-known\/http-message-signatures-directory$/;
const BOT_AUTH_DIRECTORY_SCOPE: Scope = { path: "/.well-known/http-message-signatures-directory" };

/**
 * The scope a request path falls in, judged on the path with encoded
 * slashes decoded and dot segments resolved, so `/api/..%2finternal` cannot
 * reach a control-plane route outside the proxied ones.
 */
function scopeOf(pathname: string): Scope | undefined {
  let canonical: string;
  try {
    canonical = new URL(pathname.replace(/%2f/gi, "/").replace(/%5c/gi, "\\"), "http://_").pathname;
  } catch {
    return undefined;
  }
  if (BOT_AUTH_DIRECTORY_RE.test(canonical)) {
    return BOT_AUTH_DIRECTORY_SCOPE;
  }
  return SCOPES.find(({ path }) => canonical === path || canonical.startsWith(`${path}/`));
}

export default defineHandler((event) => {
  const scope = scopeOf(event.url.pathname);
  if (!scope) throw new HTTPError({ status: 400 });
  const target = requireApiTarget() + event.url.pathname.replace(/^\/+/, "/") + event.url.search;
  return proxyRequest(event, target, {
    // The proxy hands the browser's Accept-Encoding on but drops the
    // Content-Encoding it gets back, trusting fetch to have decoded the body.
    // Node before 24 cannot decode zstd, which Chrome asks for, so the
    // browser received raw zstd. Without the header, the runtime asks only
    // for what it can decode.
    filterHeaders: ["accept-encoding"],
    forwardHeaders: scope.forwardAccept ? ["accept"] : undefined,
    fetchOptions: scope.manualRedirects ? { redirect: "manual" } : undefined,
  });
});
