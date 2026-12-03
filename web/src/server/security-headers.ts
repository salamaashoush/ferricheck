import { definePlugin } from "nitro";

// Headers every response from this server carries unless it set its own:
// the control plane's, passed through for /api, keep theirs (an artifact's
// sandbox policy, a status page logo's).
//
// Scripts and styles allow 'unsafe-inline': the server-rendered pages carry
// the router's state and the theme in inline scripts, and components set
// style attributes. Scripts also allow 'wasm-unsafe-eval' so
// WebAssembly.instantiateStreaming can load wland.wasm without allowing JS
// eval(). Everything else is held to this origin; images may come from any
// HTTPS host, since a status page shows its owner's logo.
const POLICY = [
  "default-src 'self'",
  "script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob: https:",
  "font-src 'self' data:",
  "connect-src 'self'",
  "media-src 'self' blob:",
  "worker-src 'self' blob:",
  "frame-src 'self'",
  "frame-ancestors 'self'",
  "object-src 'none'",
  "base-uri 'self'",
  "form-action 'self'",
].join("; ");

const ALWAYS: [string, string][] = [
  ["x-content-type-options", "nosniff"],
  ["x-frame-options", "SAMEORIGIN"],
  ["referrer-policy", "strict-origin-when-cross-origin"],
  ["permissions-policy", "camera=(), microphone=(), geolocation=(), payment=(), usb=()"],
];

export default definePlugin((nitro) => {
  const https = process.env.FERRICHECK_PUBLIC_URL?.startsWith("https://") ?? false;
  nitro.hooks.hook("response", (response) => {
    const headers = response.headers;
    const set = (name: string, value: string) => {
      if (!headers.has(name)) headers.set(name, value);
    };
    try {
      for (const [name, value] of ALWAYS) set(name, value);
      if (https) set("strict-transport-security", "max-age=31536000");
      if (headers.get("content-type")?.startsWith("text/html")) set("content-security-policy", POLICY);
    } catch {
      // A response whose headers are immutable is a body passed through
      // untouched, which keeps what its origin sent.
    }
  });
});
