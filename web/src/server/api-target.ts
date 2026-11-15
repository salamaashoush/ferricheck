const DEVELOPMENT_API = "http://localhost:8080";

/**
 * The control plane this server proxies to and renders against, read from
 * `FERRICHECK_API_URL` when the server runs rather than when it is built,
 * so one build serves any control plane. Only the development server falls
 * back to a local one: a built server without it refuses to start (see
 * `require-api-target.ts`) instead of quietly talking to whatever answers
 * on a default port.
 */
export function apiTarget(): string | undefined {
  const configured = process.env.FERRICHECK_API_URL?.trim();
  if (configured) return configured.replace(/\/+$/, "");
  return import.meta.env.DEV ? DEVELOPMENT_API : undefined;
}

export function requireApiTarget(): string {
  const target = apiTarget();
  if (!target) throw new Error("FERRICHECK_API_URL is not set: name the control plane this server talks to");
  return target;
}

/**
 * Where the live view and CDP sockets go: the session gateway when
 * `FERRICHECK_GATEWAY_URL` names one, so session traffic never passes
 * through the API; the control plane otherwise.
 */
export function sessionTarget(): string {
  const gateway = process.env.FERRICHECK_GATEWAY_URL?.trim();
  return gateway ? gateway.replace(/\/+$/, "") : requireApiTarget();
}
