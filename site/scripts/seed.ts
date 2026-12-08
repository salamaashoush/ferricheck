/// <reference types="node" />
import { spawn as spawnProcess, type ChildProcess } from "node:child_process";
import { mkdirSync, openSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

// Fills a throwaway stack with what the marketing site's screenshots show:
// the organization Acme, a storefront project whose checks watch the
// stand-in shop in acme.ts from two private locations, runs of a test suite,
// a browser session with a replay, and an outage that opens incidents told
// on a status page. It starts the shop and the two runners itself and keeps
// them running until it is stopped, so scripts/site/capture has live pages.
//
//   FERRICHECK_URL=http://localhost:3193 \
//   FERRICHECK_CONTROL_PLANE_URL=http://127.0.0.1:8193 \
//   FERRICHECK_SEED_DATABASE_URL=postgres://.../ferricheck_shots \
//   FERRICHECK_BIN=path/to/ferricheck \
//     bun scripts/site/seed.ts <work dir>
//
// FERRICHECK_URL is the web app of a stack started for this alone: it signs
// up salama@example.com and makes the organization `acme`. `ferricheck` and
// `ferridriver` must be found (FERRICHECK_BIN, PATH). SEED_MINUTES is how
// long the checks run before the outage (12 by default).

/** Bun's Postgres client: the scripts here run on Bun, whose types the web app does not install. */
declare const Bun: {
  SQL: new (url: string) => { unsafe(query: string, values: unknown[]): Promise<unknown>; close(): Promise<void> };
};

const url = (process.env.FERRICHECK_URL ?? "").replace(/\/+$/, "");
const bin = process.env.FERRICHECK_BIN ?? "ferricheck";
const work = process.argv[2] ?? "";
if (!url || !work) throw new Error("usage: FERRICHECK_URL=... bun scripts/site/seed.ts <work dir>");
mkdirSync(work, { recursive: true });

/** Where runners and the CLI call in: the control plane itself, which the web app does not proxy `/runner` to. */
const controlPlane = (process.env.FERRICHECK_CONTROL_PLANE_URL ?? url).replace(/\/+$/, "");

const here = dirname(fileURLToPath(import.meta.url));
const SHOP_PORT = 4193;
const shop = `http://shop.acme.localhost:${SHOP_PORT}`;
const PERSON = { name: "Salama Ashoush", email: "salama@example.com", password: "correct horse battery" };
const ORG = "acme";
const PROJECT = "storefront";

let cookie = "";

async function call<T = unknown>(method: string, path: string, body?: unknown, allow: number[] = []): Promise<T> {
  const response = await fetch(`${url}/api/v1${path}`, {
    method,
    headers: { origin: url, cookie, ...(body === undefined ? {} : { "content-type": "application/json" }) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const set = response.headers.getSetCookie().map((value) => value.split(";")[0]);
  if (set.length) cookie = set.join("; ");
  const text = await response.text();
  if (!response.ok && !allow.includes(response.status))
    throw new Error(`${method} ${path}: ${response.status} ${text}`);
  return (text ? JSON.parse(text) : undefined) as T;
}

const org = <T = unknown>(method: string, path: string, body?: unknown, allow?: number[]) =>
  call<T>(method, `/orgs/${ORG}${path}`, body, allow);
const project = <T = unknown>(method: string, path: string, body?: unknown, allow?: number[]) =>
  org<T>(method, `/projects/${PROJECT}${path}`, body, allow);

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function until<T>(what: string, probe: () => Promise<T | undefined | false>, seconds = 180): Promise<T> {
  for (let waited = 0; waited < seconds; waited += 2) {
    const found = await probe();
    if (found) return found;
    await sleep(2000);
  }
  throw new Error(`timed out waiting for ${what}`);
}

const children: ChildProcess[] = [];
function start(name: string, command: string, args: string[], env: Record<string, string> = {}) {
  const log = openSync(join(work, `${name}.log`), "a");
  const child = spawnProcess(command, args, {
    cwd: here,
    env: { ...process.env, ...env },
    stdio: ["ignore", log, log],
  });
  children.push(child);
}
function stop() {
  for (const child of children) child.kill();
}
for (const signal of ["SIGINT", "SIGTERM"] as const)
  process.on(signal, () => {
    stop();
    process.exit(0);
  });

/** Runs the CLI as an API key would, answering with what it printed and its exit code. */
function cli(args: string[], cwd: string, key: string, env: Record<string, string> = {}) {
  return new Promise<{ out: string; code: number | null }>((resolve) => {
    const child = spawnProcess(bin, args, {
      cwd,
      env: { ...process.env, FERRICHECK_URL: controlPlane, FERRICHECK_ORG: ORG, FERRICHECK_API_KEY: key, ...env },
      stdio: ["ignore", "pipe", "pipe"],
    });
    let out = "";
    child.stdout.on("data", (chunk: Buffer) => (out += chunk.toString()));
    child.stderr.on("data", (chunk: Buffer) => (out += chunk.toString()));
    child.on("exit", (code) => resolve({ out, code }));
  });
}

async function setShop(state: { outage?: boolean; slow?: boolean }) {
  await fetch(`http://127.0.0.1:${SHOP_PORT}/__state`, { method: "POST", body: JSON.stringify(state) });
}

type Named = { id: string; name: string };

async function signIn() {
  await call("POST", "/auth/signup", PERSON, [400, 409, 422]);
  await call("POST", "/auth/login", { email: PERSON.email, password: PERSON.password });
  await call(
    "POST",
    "/orgs",
    { name: "Acme", slug: ORG, project: { name: "Storefront", slug: PROJECT } },
    [400, 409, 422],
  );
}

/**
 * A browser check every minute and three browsers on one check are past the
 * Free plan, and a throwaway stack has no billing to change it through, so
 * the plan is set where the database is.
 */
async function plan() {
  const database = process.env.FERRICHECK_SEED_DATABASE_URL;
  if (!database) throw new Error("FERRICHECK_SEED_DATABASE_URL names the stack's database, to put Acme on Enterprise");
  const sql = new Bun.SQL(database);
  await sql.unsafe("UPDATE organizations SET assigned_plan = 'enterprise' WHERE slug = $1", [ORG]);
  await sql.close();
}

type Location = Named & { slug: string; runnersOnline: number };

async function locations() {
  const wanted = [
    { slug: "eu-central", name: "Frankfurt", region: "eu-central" },
    { slug: "us-east", name: "Virginia", region: "us-east" },
  ];
  const existing = await org<Location[]>("GET", "/locations");
  for (const location of wanted) {
    const found =
      existing.find((entry) => entry.slug === location.slug) ?? (await org<Location>("POST", "/locations", location));
    const { token } = await org<{ token: string }>("POST", `/locations/${found.id}/keys`, {
      name: `seed ${Date.now()}`,
    });
    start(`runner-${location.slug}`, bin, ["runner"], {
      FERRICHECK_URL: controlPlane,
      FERRICHECK_LOCATION_KEY: token,
      FERRICHECK_RUNNER_NAME: `${location.slug}-1`,
      FERRICHECK_RUNNER_WORK_DIR: join(work, `runner-${location.slug}`),
      FERRICHECK_ALLOW_PRIVATE_TARGETS: "true",
    });
  }
  await until("both runners", async () => {
    const all = await org<Location[]>("GET", "/locations");
    return wanted.every((location) => all.find((entry) => entry.slug === location.slug)?.runnersOnline);
  });
}

async function apiKey(name: string, role: string) {
  return (await org<{ token: string }>("POST", "/api-keys", { name, role })).token;
}

type Check = Named & { deployKey?: string; kind: string; pingUrl?: string };

/** Lets every check run for `minutes`, pinging the heartbeat, with one slow minute so the charts are not flat. */
async function history(checks: Check[], minutes: number) {
  const ping = checks.find((check) => check.kind === "heartbeat")?.pingUrl;
  for (let minute = 0; minute < minutes; minute++) {
    if (ping) await fetch(ping).catch(() => undefined);
    await setShop({ slow: minute === Math.floor(minutes / 2) });
    console.log(`history: minute ${minute + 1} of ${minutes}`);
    await sleep(60_000);
  }
  await setShop({ slow: false });
}

async function alerting() {
  const channels = await org<Named[]>("GET", "/channels");
  const channel =
    channels.find((entry) => entry.name === "Storefront on-call") ??
    (await org<Named>("POST", "/channels", {
      name: "Storefront on-call",
      config: { kind: "email", to: ["oncall@example.com"] },
    }));
  const routes = await project<{ channelId?: string }[]>("GET", "/alert-routes");
  if (!routes.some((route) => route.channelId === channel.id))
    await project("POST", "/alert-routes", { channelId: channel.id });
}

const COMPONENTS = [
  { name: "Storefront", description: "Browsing, the cart and sign-in", keys: ["sign-in", "storefront-port"] },
  { name: "Checkout", description: "Placing an order", keys: ["checkout"] },
  { name: "API", description: "The public API", keys: ["api-health", "catalogue"] },
  { name: "Payments", description: "Card payments", keys: ["payments"] },
];

async function statusPage(checks: Check[]) {
  type Page = Named & { slug: string };
  const page =
    (await org<Page[]>("GET", "/status-pages")).find((entry) => entry.slug === "acme") ??
    (await org<Page>("POST", "/status-pages", {
      title: "Acme Outfitters status",
      slug: "acme",
      description: "The storefront, its API and payments.",
    }));
  const existing = await org<Named[]>("GET", `/status-pages/${page.id}/components`);
  for (const component of COMPONENTS) {
    const body = {
      name: component.name,
      description: component.description,
      checkIds: checks.filter((check) => component.keys.includes(check.deployKey ?? "")).map((check) => check.id),
      // The report is written by hand below, as a person would write it.
      automation: {
        mode: "off",
        impact: "partial_outage",
        cooldownMinutes: 30,
        firstMessage: "",
        lastMessage: "",
        notify: false,
      },
    };
    const found = existing.find((entry) => entry.name === component.name);
    if (found) await org("PUT", `/status-pages/${page.id}/components/${found.id}`, body);
    else await org("POST", `/status-pages/${page.id}/components`, body);
  }
  await org("PATCH", `/status-pages/${page.id}`, { published: true }, [400, 422]);
  const components = await org<Named[]>("GET", `/status-pages/${page.id}/components`);
  return { id: page.id, component: (name: string) => components.find((entry) => entry.name === name)!.id };
}

/** One run of the suite in acme/e2e, as a GitHub Actions job on main at `commit` would start it. */
async function suiteRun(key: string, commit: string, build: number) {
  const { out, code } = await cli(
    ["run", "--project", PROJECT, "--location", "eu-central", "--source", "acme/storefront:e2e"],
    join(here, "acme", "e2e"),
    key,
    {
      CI: "true",
      GITHUB_ACTIONS: "true",
      GITHUB_REPOSITORY: "acme/storefront",
      GITHUB_SERVER_URL: "https://github.com",
      GITHUB_REF: "refs/heads/main",
      GITHUB_REF_NAME: "main",
      GITHUB_REF_TYPE: "branch",
      GITHUB_EVENT_NAME: "push",
      GITHUB_SHA: commit,
      GITHUB_RUN_ID: String(build),
      GITHUB_RUN_ATTEMPT: "1",
      GITHUB_WORKFLOW: "e2e",
      GITHUB_JOB: "e2e",
    },
  );
  console.log(`suite run at ${commit.slice(0, 7)}: exit ${code}\n${out.split("\n").slice(-3).join("\n")}`);
}

/** A browser session opened over MCP, as an agent would, driven through the shop and left with a replay. */
async function session() {
  const eu = (await org<Location[]>("GET", "/locations")).find((location) => location.slug === "eu-central")!;
  const made = await project<{ id?: string; session?: { id: string }; connectUrl?: string }>("POST", "/sessions", {
    locationId: eu.id,
    kind: "mcp",
    url: `${shop}/`,
    name: "Reproduce the checkout failure",
    labels: { incident: "checkout" },
  });
  const id = made.session?.id ?? made.id!;
  const connect = made.connectUrl ?? (await project<{ url: string }>("POST", `/sessions/${id}/connect`, {})).url;
  let mcpSession = "";
  const rpc = async (method: string, params: unknown, notification = false) => {
    const response = await fetch(connect, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        ...(mcpSession ? { "mcp-session-id": mcpSession } : {}),
      },
      body: JSON.stringify({ jsonrpc: "2.0", ...(notification ? {} : { id: Date.now() }), method, params }),
    });
    mcpSession = response.headers.get("mcp-session-id") ?? mcpSession;
    const text = await response.text();
    if (!response.ok) throw new Error(`${method}: ${response.status} ${text}`);
  };
  await rpc("initialize", {
    protocolVersion: "2025-03-26",
    capabilities: {},
    clientInfo: { name: "seed", version: "1" },
  });
  await rpc("notifications/initialized", {}, true);
  const steps = [
    `await page.goto(${JSON.stringify(`${shop}/`)});`,
    `await page.getByRole("link", { name: /Field jacket/ }).click();`,
    `await page.getByRole("button", { name: "Add to cart" }).click();`,
    `await page.getByRole("link", { name: "Checkout" }).click();`,
    `await page.waitForTimeout(1500);`,
  ];
  for (const source of steps) {
    await rpc("tools/call", { name: "run_script", arguments: { source } });
    await sleep(1200);
  }
  await project("POST", `/sessions/${id}/end`, {});
}

type Incident = { id: string; number: number; checkId?: string };

/** Breaks the shop's payments until its checks open incidents, then works them as a team would. */
async function outage(checks: Check[], status: Awaited<ReturnType<typeof statusPage>>, ciKey: string) {
  await setShop({ outage: true });
  const open = async () => (await project<{ items: Incident[] }>("GET", "/incidents?status=open")).items;
  const incidents = await until(
    "the outage's incidents",
    async () => ((await open()).length >= 2 ? open() : undefined),
    600,
  );
  const checkout = checks.find((check) => check.deployKey === "checkout")?.id;
  const parent = incidents.find((incident) => incident.checkId === checkout) ?? incidents[0]!;
  for (const incident of incidents)
    if (incident.id !== parent.id) await project("PATCH", `/incidents/${incident.id}`, { parentId: parent.id });
  await project("POST", `/incidents/${parent.id}/acknowledge`, {});
  await project("POST", `/incidents/${parent.id}/comments`, {
    body: "Payments provider health is 503 from both locations. Checkout renders the provider error instead of the form; the trace on the last run shows it.",
  });
  await org("POST", `/status-pages/${status.id}/reports`, {
    title: "Card payments are failing at checkout",
    state: "investigating",
    message: "Some customers cannot complete checkout. We are investigating with our payment provider.",
    components: [
      { componentId: status.component("Checkout"), impact: "major_outage" },
      { componentId: status.component("Payments"), impact: "major_outage" },
    ],
    incidentIds: [parent.id],
    notify: false,
  });
  // The build that lands during the outage is the failed run the suite's pages show.
  await suiteRun(ciKey, "c41f9a27d0e85b3a6f1e92c7b8d4503e7a19f6c2", 8852);
  return parent;
}

start("acme", "bun", [join(here, "acme.ts"), String(SHOP_PORT)]);
await until("the shop", () =>
  fetch(`http://127.0.0.1:${SHOP_PORT}/api/health`)
    .then((response) => response.ok)
    .catch(() => false),
);
await signIn();
await plan();
await locations();
const deployed = await cli(["deploy", "--yes"], join(here, "acme"), await apiKey(`seed ${Date.now()}`, "admin"));
if (deployed.code !== 0) throw new Error(`ferricheck deploy: exit ${deployed.code}\n${deployed.out}`);
const checks = await project<Check[]>("GET", "/checks?limit=100");
await alerting();
const status = await statusPage(checks);
const ciKey = await apiKey("CI", "member");
await suiteRun(ciKey, "4f1c2a9be07d35a8c6e1f402b9d7a3c5e8160f2d", 8841);
await suiteRun(ciKey, "b03e7d15c9a2f486e0d3b7a1c5f92e4d6a8b0c37", 8846);
await history(checks, Number(process.env.SEED_MINUTES ?? 12));
await session();
const incident = await outage(checks, status, ciKey);
console.log(`INC-${incident.number} is open; ${shop} and the runners stay up until this is stopped.`);
await new Promise(() => undefined);
