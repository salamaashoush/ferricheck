/// <reference types="node" />
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { createServer, type IncomingMessage } from "node:http";
import type { AddressInfo } from "node:net";

// Proves the built server takes its control plane from FERRICHECK_API_URL
// when it starts, not when it was built: it starts the build in .output
// against a stand-in control plane on a port chosen now, and checks that the
// proxy and server rendering both reach it, that the proxy holds a request
// open as long as the control plane does, and that a server told nothing
// refuses to start.
//   bun run build && bun scripts/api-target.ts

const output = new URL("../.output/server/index.mjs", import.meta.url).pathname;

// Well past Bun's default idle timeout of 10 seconds, which its timer can
// overrun by a few seconds, as the CLI's 25-second long polls are: the
// control plane answers nothing until then.
const HELD_MS = 20_000;

type Seen = { method: string; url: string; accept?: string; cookie?: string };

async function standIn() {
  const seen: Seen[] = [];
  const server = createServer((request: IncomingMessage, response) => {
    seen.push({
      method: request.method ?? "",
      url: request.url ?? "",
      accept: request.headers.accept,
      cookie: request.headers.cookie,
    });
    if (request.url === "/api/v1/redirect") {
      response.writeHead(303, { location: "/elsewhere", "set-cookie": "fc=1; Path=/" }).end();
      return;
    }
    if (request.url?.startsWith("/api/v1/held")) {
      setTimeout(() => {
        response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ held: true }));
      }, HELD_MS);
      return;
    }
    response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify({ from: "stand-in" }));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { seen, server, url: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

async function freePort(): Promise<number> {
  const probe = createServer();
  await new Promise<void>((resolve) => probe.listen(0, "127.0.0.1", resolve));
  const { port } = probe.address() as AddressInfo;
  await new Promise((resolve) => probe.close(resolve));
  return port;
}

function start(env: Record<string, string | undefined>) {
  const child = spawn(process.execPath, [output], {
    env: { ...process.env, FERRICHECK_API_URL: undefined, ...env },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let log = "";
  child.stdout?.on("data", (chunk: Buffer) => (log += chunk.toString()));
  child.stderr?.on("data", (chunk: Buffer) => (log += chunk.toString()));
  return { child, log: () => log };
}

async function listening(base: string, child: ChildProcess, log: () => string) {
  for (let attempt = 0; attempt < 100; attempt++) {
    if (child.exitCode !== null) throw new Error(`the server exited: ${log()}`);
    try {
      await fetch(`${base}/favicon.ico`);
      return;
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  }
  throw new Error(`the server never listened: ${log()}`);
}

async function refusesWithoutTarget() {
  const port = await freePort();
  const { child, log } = start({ PORT: String(port) });
  const code = await new Promise<number | null>((resolve) => {
    const timer = setTimeout(() => {
      child.kill();
      resolve(null);
    }, 10000);
    child.on("exit", (exitCode) => {
      clearTimeout(timer);
      resolve(exitCode);
    });
  });
  assert.notEqual(code, null, "a server without FERRICHECK_API_URL kept running");
  assert.notEqual(code, 0);
  assert.match(log(), /FERRICHECK_API_URL is not set/);
}

async function followsTarget() {
  const api = await standIn();
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const { child, log } = start({ PORT: String(port), FERRICHECK_API_URL: api.url });
  try {
    await listening(base, child, log);

    const proxied = await fetch(`${base}/api/v1/orgs/acme/checks?limit=5`);
    assert.equal(proxied.status, 200);
    assert.deepEqual(await proxied.json(), { from: "stand-in" });
    assert.ok(api.seen.some((r) => r.url === "/api/v1/orgs/acme/checks?limit=5"));

    const redirect = await fetch(`${base}/api/v1/redirect`, { redirect: "manual" });
    assert.equal(redirect.status, 303, "the proxy followed a redirect the browser must follow");
    assert.equal(redirect.headers.get("set-cookie"), "fc=1; Path=/");

    await fetch(`${base}/mcp`, { method: "POST", headers: { accept: "application/json, text/event-stream" } });
    assert.equal(api.seen.find((r) => r.url === "/mcp")?.accept, "application/json, text/event-stream");

    for (const path of ["/ping/token", "/trace/view", "/install.sh", "/.well-known/oauth-authorization-server"]) {
      assert.equal((await fetch(`${base}${path}`)).status, 200, path);
      assert.ok(
        api.seen.some((r) => r.url === path),
        `${path} did not reach the control plane`,
      );
    }

    const held = await fetch(`${base}/api/v1/held?waitSeconds=25`).catch((error: unknown) => error);
    assert.ok(held instanceof Response, `a request held open past 10 seconds was cut: ${String(held)}`);
    assert.equal(held.status, 200);
    assert.deepEqual(await held.json(), { held: true });

    const before = api.seen.length;
    const escape = await fetch(`${base}/api/..%2finternal/v1/tunnels/link`);
    assert.equal(escape.status, 400);
    assert.equal(api.seen.length, before, "a path outside the proxied scopes reached the control plane");

    await fetch(`${base}/acme`, { headers: { cookie: "fc_session=salama" } });
    assert.ok(
      api.seen.some((r) => r.url.startsWith("/api/") && r.cookie === "fc_session=salama"),
      `server rendering did not call the control plane: ${JSON.stringify(api.seen)}`,
    );
  } finally {
    child.kill();
    api.server.close();
  }
}

await refusesWithoutTarget();
await followsTarget();
console.log("the built server follows FERRICHECK_API_URL at run time");
