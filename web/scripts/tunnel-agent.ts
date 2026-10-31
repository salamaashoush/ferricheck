/// <reference types="node" />
import { createServer } from "node:http";

// Tunnel agents for the end-to-end specs, at the protocol level: each holds
// the sockets a `ferricheck tunnel` would, with the key a spec just made, so
// a page can watch one connect without a binary to install. It opens no
// connection for a job; the specs only need an agent to be there.
//   bun scripts/tunnel-agent.ts <http port>
// POST /agents { url, key, name?, sockets?, hostname? } connects one and
// answers { id } once a socket is open; DELETE /agents/<id> drops it.

type Agent = { sockets: WebSocket[] };

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/tunnel-agent.ts <http port>");
const agents = new Map<string, Agent>();

// Bun's WebSocket takes headers, which the browser's does not.
const Socket = WebSocket as unknown as new (url: string, options: { headers: Record<string, string> }) => WebSocket;

type Connect = { url: string; key: string; name?: string; sockets?: number; hostname?: string };

function connect(request: Connect): Promise<string> {
  const id = crypto.randomUUID();
  const count = request.sockets ?? 1;
  const opened: Promise<void>[] = [];
  const sockets: WebSocket[] = [];
  for (let index = 0; index < count; index += 1) {
    const url = new URL("/tunnel/v1/socket", request.url);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    url.search = new URLSearchParams({
      agent: id,
      connection: String(index),
      sockets: String(count),
      protocol: "2",
      version: "0.1.0",
      hostname: request.hostname ?? "e2e-agent",
      ...(request.name ? { name: request.name } : {}),
    }).toString();
    const socket = new Socket(url.toString(), { headers: { authorization: `Bearer ${request.key}` } });
    sockets.push(socket);
    opened.push(
      new Promise((resolve, reject) => {
        socket.addEventListener("open", () => resolve());
        socket.addEventListener("error", () => reject(new Error("the control plane refused the socket")));
      }),
    );
  }
  agents.set(id, { sockets });
  return Promise.all(opened).then(() => id);
}

function read(request: import("node:http").IncomingMessage): Promise<string> {
  return new Promise((resolve) => {
    let text = "";
    request.on("data", (chunk: Buffer) => (text += chunk.toString("utf8")));
    request.on("end", () => resolve(text));
  });
}

createServer(async (request, response) => {
  const send = (status: number, body: unknown) => {
    response.writeHead(status, { "content-type": "application/json" });
    response.end(JSON.stringify(body));
  };
  if (request.method === "GET" && request.url === "/health") return send(200, { agents: agents.size });
  if (request.method === "POST" && request.url === "/agents") {
    try {
      return send(201, { id: await connect(JSON.parse(await read(request)) as Connect) });
    } catch (error) {
      return send(502, { error: String(error) });
    }
  }
  const dropped = request.method === "DELETE" && request.url?.match(/^\/agents\/([\w-]+)$/);
  if (dropped) {
    const agent = agents.get(dropped[1] ?? "");
    for (const socket of agent?.sockets ?? []) socket.close();
    agents.delete(dropped[1] ?? "");
    return send(agent ? 200 : 404, {});
  }
  send(404, { error: "not found" });
}).listen(port, "127.0.0.1");
