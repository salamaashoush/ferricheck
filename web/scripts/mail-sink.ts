/// <reference types="node" />
import { createServer as createHttpServer } from "node:http";
import { createServer as createSmtpServer } from "node:net";

// The end-to-end stack's mail server: accepts what the control plane sends
// over SMTP and lists it as JSON, so a spec can follow a link that only
// travels by email (an invitation). It keeps everything in memory.
//   bun scripts/mail-sink.ts <smtp port> <http port>
// GET /messages lists every message, newest last; ?to= keeps one address.

type Message = { to: string[]; text: string };

const [smtpPort, httpPort] = process.argv.slice(2).map(Number);
if (!smtpPort || !httpPort) throw new Error("usage: bun scripts/mail-sink.ts <smtp port> <http port>");
const messages: Message[] = [];

/** The body after the headers, with quoted-printable undone when the headers say so. */
function body(data: string): string {
  const split = data.indexOf("\r\n\r\n");
  const headers = split < 0 ? "" : data.slice(0, split);
  const text = split < 0 ? data : data.slice(split + 4);
  if (!/^content-transfer-encoding:\s*quoted-printable/im.test(headers)) return text;
  return text
    .replace(/=\r\n/g, "")
    .replace(/=([0-9A-F]{2})/g, (_, hex: string) => String.fromCharCode(Number.parseInt(hex, 16)));
}

createSmtpServer((socket) => {
  let buffer = "";
  let to: string[] = [];
  let reading = false;
  socket.write("220 e2e mail sink\r\n");
  socket.on("data", (chunk) => {
    buffer += chunk.toString("utf8");
    for (;;) {
      if (reading) {
        const end = buffer.indexOf("\r\n.\r\n");
        if (end < 0) return;
        messages.push({ to, text: body(buffer.slice(0, end).replace(/^\.\./gm, ".")) });
        buffer = buffer.slice(end + 5);
        reading = false;
        to = [];
        socket.write("250 queued\r\n");
        continue;
      }
      const end = buffer.indexOf("\r\n");
      if (end < 0) return;
      const line = buffer.slice(0, end);
      buffer = buffer.slice(end + 2);
      const verb = line.slice(0, 4).toUpperCase();
      if (verb === "RCPT") {
        to.push(line.replace(/^RCPT TO:\s*<?([^>\s]*)>?.*$/i, "$1").toLowerCase());
        socket.write("250 ok\r\n");
      } else if (verb === "DATA") {
        reading = true;
        socket.write("354 end with a dot\r\n");
      } else if (verb === "QUIT") {
        socket.end("221 bye\r\n");
        return;
      } else {
        if (verb === "RSET") to = [];
        socket.write("250 ok\r\n");
      }
    }
  });
}).listen(smtpPort, "127.0.0.1");

createHttpServer((request, response) => {
  const url = new URL(request.url ?? "/", "http://sink");
  if (url.pathname !== "/messages") {
    response.writeHead(404).end();
    return;
  }
  const address = url.searchParams.get("to")?.toLowerCase();
  const listed = address ? messages.filter((message) => message.to.includes(address)) : messages;
  response.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(listed));
}).listen(httpPort, "127.0.0.1");
