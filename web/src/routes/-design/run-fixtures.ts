import type { HttpHop, NetworkEntry, Step } from "#/components/app/run/types";

const action = (id: string, title: string, startMs: number, durationMs: number, line: number): Step => ({
  id,
  title,
  category: "action",
  status: "passed",
  startMs,
  durationMs,
  line,
});

export const STEPS: Step[] = [
  {
    id: "test.step@0",
    title: "log in",
    category: "step",
    status: "passed",
    startMs: 25,
    durationMs: 242,
    children: [
      action("call@2", "Navigate to https://shop.example.com/", 25, 170, 5),
      action("call@3", "Fill \"<secret>APP_PASSWORD</secret>\" into getByPlaceholder('Password')", 195, 10, 7),
      action("call@4", "Click getByRole('button', { name: 'Log in' })", 205, 29, 8),
    ],
  },
  {
    id: "test.step@1",
    title: "check out",
    category: "step",
    status: "failed",
    startMs: 267,
    durationMs: 5227,
    children: [
      action("call@6", "Click getByRole('button', { name: 'Finish' })", 267, 50, 16),
      {
        id: "call@7",
        title: "Expect getByText('Order confirmed') to be visible",
        category: "expect",
        status: "failed",
        startMs: 490,
        durationMs: 5004,
        line: 17,
        error: {
          message:
            "expect(locator).toBeVisible() failed\n\nLocator: getByText('Order confirmed')\nExpected: visible\nTimeout: 5000ms\nError: element(s) not found",
          callLog: ["Expect \"toBeVisible\" getByText('Order confirmed') with timeout 5000ms"],
        },
      },
    ],
  },
];

export const SCRIPT = Array.from({ length: 20 }, (_, i) =>
  i === 16 ? "    await expect(page.getByText('Order confirmed')).toBeVisible();" : `    // line ${i + 1}`,
).join("\n");

const entry = (id: string, url: string, status: number, startMs: number, phases: number[]): NetworkEntry => ({
  id,
  method: "GET",
  url,
  status,
  mimeType: "text/html",
  sizeBytes: 1349,
  startMs,
  durationMs: phases.reduce((a, b) => a + b, 0),
  phases: { dnsMs: phases[0], connectMs: phases[1], tlsMs: phases[2], waitMs: phases[3], receiveMs: phases[4] },
  stepId: "test.step@0",
});

export const NETWORK: NetworkEntry[] = [
  entry("req-0", "https://shop.example.com/", 200, 26, [2, 44, 31, 14, 1]),
  entry("req-1", "https://shop.example.com/assets/app.js", 200, 120, [0, 0, 0, 16, 3]),
  entry("req-2", "https://shop.example.com/api/cart", 500, 300, [0, 0, 0, 42, 1]),
];

export const HOPS: HttpHop[] = [
  {
    url: "http://api.example.com/v1/status",
    status: 301,
    httpVersion: "HTTP/1.1",
    remoteAddress: "203.0.113.10:80",
    location: "https://api.example.com/v1/status",
    timings: { dnsMs: 15, connectMs: 21, tlsMs: null, firstByteMs: 19, downloadMs: 0, totalMs: 55 },
    headers: [],
  },
  {
    url: "https://api.example.com/v1/status",
    status: 200,
    httpVersion: "HTTP/2",
    remoteAddress: "203.0.113.10:443",
    timings: { dnsMs: 2, connectMs: 16, tlsMs: 28, firstByteMs: 263, downloadMs: 1, totalMs: 310 },
    headers: [],
  },
];
