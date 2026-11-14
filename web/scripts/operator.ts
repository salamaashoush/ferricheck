/// <reference types="node" />
import { createServer } from "node:http";
import { SQL } from "bun";

// What the end-to-end stack's operator does on the control plane's host,
// for specs that need it: moves an organization to another plan, as the
// load tool does, so a spec can hold more checks than the free plan's.
//   DATABASE_URL=... bun scripts/operator.ts <port>
//   POST /plan {"org": "<slug>", "plan": "enterprise"}

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/operator.ts <port>");
const database = process.env.DATABASE_URL ? new SQL(process.env.DATABASE_URL) : undefined;

createServer((request, response) => {
  if (request.url === "/health") {
    response.end("ok");
    return;
  }
  if (request.method !== "POST" || request.url !== "/plan") {
    response.writeHead(404).end();
    return;
  }
  let body = "";
  request.on("data", (chunk: Buffer) => (body += chunk.toString()));
  request.on("end", () => {
    if (!database) {
      response.writeHead(503).end("the stack names no database");
      return;
    }
    const { org, plan } = JSON.parse(body) as { org: string; plan: string };
    database`UPDATE organizations SET plan = ${plan} WHERE slug = ${org}`.then(
      (rows) => response.writeHead(rows.count === 1 ? 204 : 404).end(),
      (error: Error) => response.writeHead(500).end(error.message),
    );
  });
}).listen(port, "127.0.0.1");
