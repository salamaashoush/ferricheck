/// <reference types="node" />
import { createServer } from "node:http";
import type { IncomingMessage, ServerResponse } from "node:http";

// The end-to-end stack's Splunk HTTP Event Collector, indexer
// acknowledgement on: every token is accepted, every event acknowledged at
// once. It keeps everything in memory.
//   bun scripts/fake-splunk.ts <port>
//   GET /control/events?token=... lists the events sent with that token.

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/fake-splunk.ts <port>");

const events = new Map<string, unknown[]>();
const acks = new Map<string, number>();

function json(response: ServerResponse, status: number, body: unknown) {
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
}

async function read(request: IncomingMessage) {
  const chunks: Buffer[] = [];
  for await (const chunk of request) chunks.push(chunk as Buffer);
  return Buffer.concat(chunks).toString("utf8");
}

/** HEC's body: events one after another, not an array. */
function parse(body: string) {
  const parsed: unknown[] = [];
  let depth = 0;
  let start = -1;
  let quoted = false;
  for (let at = 0; at < body.length; at++) {
    const c = body[at];
    if (quoted) {
      if (c === "\\") at++;
      else if (c === '"') quoted = false;
    } else if (c === '"') quoted = true;
    else if (c === "{") {
      if (depth++ === 0) start = at;
    } else if (c === "}" && --depth === 0) parsed.push(JSON.parse(body.slice(start, at + 1)));
  }
  return parsed;
}

createServer(async (request, response) => {
  const url = new URL(request.url ?? "/", "http://localhost");
  if (url.pathname === "/health") return json(response, 200, { ok: true });
  if (request.method === "GET" && url.pathname === "/control/events")
    return json(response, 200, events.get(url.searchParams.get("token") ?? "") ?? []);
  const token = /^Splunk (.+)$/.exec(request.headers.authorization ?? "")?.[1];
  if (!token) return json(response, 401, { text: "Token is required", code: 2 });
  const channel = request.headers["x-splunk-request-channel"];
  if (typeof channel !== "string") return json(response, 400, { text: "Data channel is missing", code: 10 });
  const body = await read(request);
  if (request.method === "POST" && url.pathname === "/services/collector/event") {
    events.set(token, [...(events.get(token) ?? []), ...parse(body)]);
    const ack = acks.get(channel) ?? 0;
    acks.set(channel, ack + 1);
    return json(response, 200, { text: "Success", code: 0, ackId: ack });
  }
  if (request.method === "POST" && url.pathname === "/services/collector/ack") {
    const asked = (JSON.parse(body) as { acks: number[] }).acks;
    const sent = acks.get(channel) ?? 0;
    return json(response, 200, { acks: Object.fromEntries(asked.map((ack) => [String(ack), ack < sent])) });
  }
  return json(response, 404, { text: "The requested URL was not found on this server.", code: 404 });
}).listen(port, "127.0.0.1");
