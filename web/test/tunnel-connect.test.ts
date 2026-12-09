import { describe, expect, test } from "bun:test";

// `tunnel-connect.tsx` imports the isomorphic API client, which reads FERRICHECK_API_URL on server/test import.
process.env.FERRICHECK_API_URL ??= "http://127.0.0.1:4000";

const { allowlistCovers, buildTunnelCliCommand, buildTunnelDockerCommand, extractAllowlistEntry, isLocalTargetUrl } =
  await import("#/components/app/session/tunnel-connect");

describe("isLocalTargetUrl", () => {
  test("detects loopback, dev TLDs, and RFC1918 private network URLs", () => {
    expect(isLocalTargetUrl("http://localhost:3000")).toBe(true);
    expect(isLocalTargetUrl("http://localhost:3000/login?next=/app")).toBe(true);
    expect(isLocalTargetUrl("https://LOCALHOST/")).toBe(true);
    expect(isLocalTargetUrl("http://127.0.0.1:8080")).toBe(true);
    expect(isLocalTargetUrl("http://127.0.1.1:5173")).toBe(true);
    expect(isLocalTargetUrl("http://[::1]:3000")).toBe(true);
    expect(isLocalTargetUrl("http://0.0.0.0:8000")).toBe(true);
    expect(isLocalTargetUrl("http://my-app.local:3000")).toBe(true);
    expect(isLocalTargetUrl("http://api.localhost:4000")).toBe(true);
    expect(isLocalTargetUrl("https://shop.test/checkout")).toBe(true);
    expect(isLocalTargetUrl("https://admin.internal:8443")).toBe(true);
    expect(isLocalTargetUrl("http://192.168.1.5:3000")).toBe(true);
    expect(isLocalTargetUrl("http://10.0.0.1:8080")).toBe(true);
    expect(isLocalTargetUrl("http://172.16.0.10:3000")).toBe(true);
    expect(isLocalTargetUrl("http://172.31.255.254")).toBe(true);
    expect(isLocalTargetUrl("localhost:3000")).toBe(true);
  });

  test("returns false for public domains, public IPs, and invalid inputs", () => {
    expect(isLocalTargetUrl("https://example.com")).toBe(false);
    expect(isLocalTargetUrl("https://app.ferricheck.com/dashboard")).toBe(false);
    expect(isLocalTargetUrl("https://localhost.example.com")).toBe(false);
    expect(isLocalTargetUrl("https://my.local.example.com")).toBe(false);
    expect(isLocalTargetUrl("http://172.15.0.1:8080")).toBe(false);
    expect(isLocalTargetUrl("http://172.32.0.1:8080")).toBe(false);
    expect(isLocalTargetUrl("http://8.8.8.8")).toBe(false);
    expect(isLocalTargetUrl("http://192.169.1.1")).toBe(false);
    expect(isLocalTargetUrl("")).toBe(false);
    expect(isLocalTargetUrl("   ")).toBe(false);
    expect(isLocalTargetUrl("https://")).toBe(false);
    expect(isLocalTargetUrl("javascript:alert(1)")).toBe(false);
  });
});

describe("extractAllowlistEntry", () => {
  test("extracts host:port with default HTTP/HTTPS ports and explicit ports", () => {
    expect(extractAllowlistEntry("http://localhost:3000/login")).toBe("localhost:3000");
    expect(extractAllowlistEntry("http://localhost/api")).toBe("localhost:80");
    expect(extractAllowlistEntry("https://app.local/dashboard")).toBe("app.local:443");
    expect(extractAllowlistEntry("https://APP.LOCAL:8443/v1")).toBe("app.local:8443");
    expect(extractAllowlistEntry("http://127.0.0.1:5173")).toBe("127.0.0.1:5173");
    expect(extractAllowlistEntry("http://[::1]:3000/test")).toBe("[::1]:3000");
    expect(extractAllowlistEntry("http://[::1]/test")).toBe("[::1]:80");
    expect(extractAllowlistEntry("https://[::1]/test")).toBe("[::1]:443");
    expect(extractAllowlistEntry("localhost:3000")).toBe("localhost:3000");
    expect(extractAllowlistEntry("http://localhost.:3000/login")).toBe("localhost:3000");
    expect(extractAllowlistEntry("https://app.local.:8443/v1")).toBe("app.local:8443");
  });

  test("returns null for empty or invalid URLs", () => {
    expect(extractAllowlistEntry("")).toBeNull();
    expect(extractAllowlistEntry("   ")).toBeNull();
    expect(extractAllowlistEntry("https://")).toBeNull();
    expect(extractAllowlistEntry("ftp://localhost:21")).toBeNull();
    expect(extractAllowlistEntry("not a url")).toBeNull();
  });
});

describe("allowlistCovers", () => {
  test("matches exact entries case-insensitively", () => {
    expect(allowlistCovers(["localhost:3000"], "localhost:3000")).toBe(true);
    expect(allowlistCovers(["LOCALHOST:3000"], "localhost:3000")).toBe(true);
    expect(allowlistCovers(["[::1]:3000"], "[::1]:3000")).toBe(true);
    expect(allowlistCovers(["localhost:3000"], "localhost:3001")).toBe(false);
    expect(allowlistCovers([], "localhost:3000")).toBe(false);
  });

  test("matches wildcard ports, port lists/ranges, subdomain wildcards, and CIDRs", () => {
    expect(allowlistCovers(["localhost:*"], "localhost:3000")).toBe(true);
    expect(allowlistCovers(["localhost:3000,8000-8100"], "localhost:8080")).toBe(true);
    expect(allowlistCovers(["localhost:3000,8000-8100"], "localhost:9000")).toBe(false);
    expect(allowlistCovers(["*.local:3000"], "app.local:3000")).toBe(true);
    expect(allowlistCovers(["*.local:3000"], "sub.app.local:3000")).toBe(true);
    expect(allowlistCovers(["*.local:3000"], "local:3000")).toBe(false);
    expect(allowlistCovers(["*.local:3000"], "app.local:4000")).toBe(false);
    expect(allowlistCovers(["10.0.0.0/8:*"], "10.42.1.5:8080")).toBe(true);
    expect(allowlistCovers(["10.0.0.0/8:*"], "192.168.1.5:8080")).toBe(false);
  });

  test("wildcard host `*` covers public hosts only, matching Rust Host::Any", () => {
    expect(allowlistCovers(["*:*"], "api.example.com:443")).toBe(true);
    expect(allowlistCovers(["*:*"], "8.8.8.8:443")).toBe(true);
    expect(allowlistCovers(["*:443"], "api.example.com:443")).toBe(true);
    expect(allowlistCovers(["*:443"], "api.example.com:80")).toBe(false);
    expect(allowlistCovers(["*:*"], "localhost:3000")).toBe(false);
    expect(allowlistCovers(["*:*"], "127.0.0.1:8080")).toBe(false);
    expect(allowlistCovers(["*:*"], "[::1]:3000")).toBe(false);
    expect(allowlistCovers(["*:*"], "192.168.1.5:8080")).toBe(false);
    expect(allowlistCovers(["*:*"], "10.0.0.1:8080")).toBe(false);
    expect(allowlistCovers(["*:*"], "172.16.0.10:3000")).toBe(false);
    expect(allowlistCovers(["*:*"], "anything.internal:9999")).toBe(false);
  });
});

describe("buildTunnelCliCommand", () => {
  test("builds the clean 1-line CLI command and trims trailing slash on origin", () => {
    expect(buildTunnelCliCommand("https://app.ferricheck.com", "fct_abc123")).toBe(
      "FERRICHECK_URL=https://app.ferricheck.com FERRICHECK_TUNNEL_KEY=fct_abc123 ferricheck-tunnel",
    );
    expect(buildTunnelCliCommand("https://app.ferricheck.com/", "fct_abc123")).toBe(
      "FERRICHECK_URL=https://app.ferricheck.com FERRICHECK_TUNNEL_KEY=fct_abc123 ferricheck-tunnel",
    );
  });
});

describe("buildTunnelDockerCommand", () => {
  test("uses the dedicated ferricheck-tunnel image without extra CLI subcommand args", () => {
    expect(
      buildTunnelDockerCommand(
        "https://app.ferricheck.com/",
        "fct_abc123",
        "ghcr.io/salamaashoush/ferricheck-tunnel:0.1.0",
      ),
    ).toBe(
      "docker run --rm --network host -e FERRICHECK_URL=https://app.ferricheck.com -e FERRICHECK_TUNNEL_KEY=fct_abc123 ghcr.io/salamaashoush/ferricheck-tunnel:0.1.0",
    );
    expect(buildTunnelDockerCommand("https://app.ferricheck.com", "fct_abc123")).toBe(
      "docker run --rm --network host -e FERRICHECK_URL=https://app.ferricheck.com -e FERRICHECK_TUNNEL_KEY=fct_abc123 ghcr.io/salamaashoush/ferricheck-tunnel:latest",
    );
  });
});
