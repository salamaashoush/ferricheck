import { describe, expect, test } from "bun:test";

// `url-probe.tsx` imports the isomorphic API client, which reads FERRICHECK_API_URL on server/test import.
process.env.FERRICHECK_API_URL ??= "http://127.0.0.1:4000";

const {
  PROBE_KEYS,
  buildCheckInputFromProbe,
  buildProbeRequests,
  daysUntilExpiry,
  detectPastedUrl,
  extractCertIssuer,
  normalizeProbeUrl,
} = await import("#/components/app/url-probe");

describe("normalizeProbeUrl", () => {
  test("accepts valid http and https URLs and extracts host and port", () => {
    const https = normalizeProbeUrl("https://example.com/status?ok=1");
    expect(https).toEqual({
      ok: true,
      value: {
        url: "https://example.com/status?ok=1",
        hostname: "example.com",
        port: 443,
        isHttps: true,
      },
    });

    const http = normalizeProbeUrl("http://localhost:8080/health");
    expect(http).toEqual({
      ok: true,
      value: {
        url: "http://localhost:8080/health",
        hostname: "localhost",
        port: 8080,
        isHttps: false,
      },
    });
  });

  test("auto-prefixes https:// for bare domains and host:port", () => {
    const bare = normalizeProbeUrl("  docs.example.com/guide ");
    expect(bare.ok).toBe(true);
    if (bare.ok) {
      expect(bare.value.url).toBe("https://docs.example.com/guide");
      expect(bare.value.hostname).toBe("docs.example.com");
      expect(bare.value.port).toBe(443);
      expect(bare.value.isHttps).toBe(true);
    }

    const withPort = normalizeProbeUrl("staging.example.com:8443/api");
    expect(withPort.ok).toBe(true);
    if (withPort.ok) {
      expect(withPort.value.url).toBe("https://staging.example.com:8443/api");
      expect(withPort.value.port).toBe(8443);
      expect(withPort.value.isHttps).toBe(true);
    }
  });

  test("rejects non-http(s) schemes and malformed inputs", () => {
    for (const bad of [
      "",
      "   ",
      "javascript:alert(1)",
      "JAVASCRIPT:alert(document.cookie)",
      "data:text/html,<script>alert(1)</script>",
      "file:///etc/passwd",
      "ftp://files.example.com",
      "mailto:ops@example.com",
      "https://example.com/has spaces",
      "not-a-domain",
    ]) {
      const res = normalizeProbeUrl(bad);
      expect(res.ok).toBe(false);
    }
  });
});

describe("detectPastedUrl", () => {
  test("detects pasted http(s) URLs for command menu instant probe", () => {
    expect(detectPastedUrl("https://ferricheck.dev/pricing")).toBe("https://ferricheck.dev/pricing");
    expect(detectPastedUrl("  http://localhost:3000/health  ")).toBe("http://localhost:3000/health");
  });

  test("ignores non-URL command menu searches and unsafe schemes", () => {
    expect(detectPastedUrl("example.com")).toBeNull();
    expect(detectPastedUrl("checkout api")).toBeNull();
    expect(detectPastedUrl("javascript:alert(1)")).toBeNull();
    expect(detectPastedUrl("https://example.com foo")).toBeNull();
    expect(detectPastedUrl("https://")).toBeNull();
  });
});

describe("buildProbeRequests & buildCheckInputFromProbe", () => {
  const parsed = normalizeProbeUrl("https://shop.example.com:8443/checkout");
  if (!parsed.ok) throw new Error("expected valid fixture URL");
  const target = parsed.value;
  const locationId = "loc-eu-west-1";

  test("builds ephemeral TestRequest payloads for all 4 probe kinds", () => {
    const reqs = buildProbeRequests(target, locationId);
    expect(Object.keys(reqs).sort()).toEqual([...PROBE_KEYS].sort());

    expect(reqs.http.kind).toBe("http");
    expect(reqs.http.locationId).toBe(locationId);
    if (reqs.http.kind === "http") {
      expect(reqs.http.config.url).toBe("https://shop.example.com:8443/checkout");
      expect(reqs.http.config.method).toBe("GET");
    }

    expect(reqs.performance.kind).toBe("performance");
    if (reqs.performance.kind === "performance") {
      expect(reqs.performance.config.url).toBe("https://shop.example.com:8443/checkout");
      expect(reqs.performance.config.device).toBe("desktop");
      expect(reqs.performance.config.capture).toEqual({
        trace: "never",
        video: "never",
        screenshot: "never",
        har: "never",
      });
    }

    expect(reqs.accessibility.kind).toBe("accessibility");
    if (reqs.accessibility.kind === "accessibility") {
      expect(reqs.accessibility.config.url).toBe("https://shop.example.com:8443/checkout");
      expect(reqs.accessibility.config.pageQuality).toEqual({ seo: null, bestPractices: null });
    }

    expect(reqs.ssl.kind).toBe("ssl");
    if (reqs.ssl.kind === "ssl") {
      expect(reqs.ssl.config.host).toBe("shop.example.com");
      expect(reqs.ssl.config.port).toBe(8443);
    }
  });

  test("uses port 443 for SSL probe when probing an http:// URL", () => {
    const httpParsed = normalizeProbeUrl("http://legacy.example.com/home");
    expect(httpParsed.ok).toBe(true);
    if (!httpParsed.ok) return;
    const reqs = buildProbeRequests(httpParsed.value, locationId);
    if (reqs.ssl.kind === "ssl") {
      expect(reqs.ssl.config.host).toBe("legacy.example.com");
      expect(reqs.ssl.config.port).toBe(443);
    }
  });

  test("builds persisted CheckInput payloads for saving any probe card", () => {
    for (const key of PROBE_KEYS) {
      const input = buildCheckInputFromProbe(key, target, locationId);
      expect(input.kind).toBe(key);
      expect(input.locations).toEqual([locationId]);
      expect(input.enabled).toBe(true);
      expect(input.name).toContain("shop.example.com");
      expect(input.intervalSeconds).toBeGreaterThanOrEqual(300);
    }
  });
});

describe("certificate helpers", () => {
  test("extracts issuer CN or O cleanly", () => {
    expect(extractCertIssuer("C=US, O=Let's Encrypt, CN=R11")).toBe("R11");
    expect(extractCertIssuer("C=US, O=Google Trust Services")).toBe("Google Trust Services");
    expect(extractCertIssuer("Custom CA")).toBe("Custom CA");
  });

  test("computes whole days until expiry", () => {
    const now = Date.parse("2026-06-01T00:00:00Z");
    expect(daysUntilExpiry("2026-07-01T00:00:00Z", now)).toBe(30);
    expect(daysUntilExpiry("2026-05-30T00:00:00Z", now)).toBe(-2);
    expect(daysUntilExpiry("invalid", now)).toBeNull();
  });
});
