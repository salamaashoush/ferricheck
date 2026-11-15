/// <reference types="node" />
import { createHmac } from "node:crypto";
import { createServer } from "node:http";
import type { ServerResponse } from "node:http";

// The end-to-end stack's Twilio: the Messages and Calls resources the
// control plane pages through, each status callback Twilio would send, and
// the webhooks a person's phone would cause, all signed with
// `X-Twilio-Signature` as Twilio signs them. It keeps everything in memory.
//   TWILIO_AUTH_TOKEN=... FERRICHECK_PUBLIC_URL=... bun scripts/fake-twilio.ts <port>
//   GET /control/messages and /control/calls list what was sent.
//   POST /control/reply {"from": "+1555...", "body": "ack 1234"} texts the
//   paging number and answers with the TwiML the control plane sent back.
//   POST /control/press {"call": "<sid>", "digits": "1"} presses keys in a
//   call and answers with the TwiML that came back.

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/fake-twilio.ts <port>");
const token = process.env.TWILIO_AUTH_TOKEN ?? "";
const publicUrl = (process.env.FERRICHECK_PUBLIC_URL ?? "").replace(/\/$/, "");

type Sent = { sid: string; to: string; from: string; body?: string; twiml?: string; callback?: string };
const messages: Sent[] = [];
const calls: Sent[] = [];
let next = 1;

function json(response: ServerResponse, status: number, body: unknown) {
  response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
}

/** Twilio's signature: the URL, then each parameter's name and value sorted by name. */
function signature(url: string, params: [string, string][]) {
  const sorted = [...params].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  const data = url + sorted.map(([name, value]) => name + value).join("");
  return createHmac("sha1", token).update(data).digest("base64");
}

/** Posts a signed form to `url`, as Twilio calls a webhook; answers its body. */
async function webhook(url: string, params: [string, string][]) {
  const response = await fetch(url, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      "x-twilio-signature": signature(url, params),
    },
    body: new URLSearchParams(params).toString(),
  });
  return { status: response.status, body: await response.text() };
}

/** Each status a text or call reports after it is taken, a moment apart. */
function report(sent: Sent, kind: "Message" | "Call", statuses: string[]) {
  const callback = sent.callback;
  if (!callback) return;
  statuses.forEach((status, i) => {
    setTimeout(
      () => {
        void webhook(callback, [
          [`${kind}Sid`, sent.sid],
          [`${kind}Status`, status],
          ["From", sent.from],
          ["To", sent.to],
        ]).catch(() => undefined);
      },
      200 * (i + 1),
    );
  });
}

function read(request: import("node:http").IncomingMessage): Promise<string> {
  return new Promise((resolve) => {
    let body = "";
    request.on("data", (chunk: Buffer) => (body += chunk.toString()));
    request.on("end", () => resolve(body));
  });
}

createServer((request, response) => {
  const url = new URL(request.url ?? "/", "http://fake");
  if (request.method === "GET") {
    if (url.pathname === "/health") return response.end("ok");
    if (url.pathname === "/control/messages") return json(response, 200, messages);
    if (url.pathname === "/control/calls") return json(response, 200, calls);
    return json(response, 404, {});
  }
  void read(request).then(async (body) => {
    const created = url.pathname.match(/^\/2010-04-01\/Accounts\/([^/]+)\/(Messages|Calls)\.json$/);
    if (created) {
      const form = new URLSearchParams(body);
      const kind = created[2] === "Messages" ? "Message" : "Call";
      const sent: Sent = {
        sid: `${kind === "Message" ? "SM" : "CA"}${String(next++).padStart(32, "0")}`,
        to: form.get("To") ?? "",
        from: form.get("From") ?? "",
        body: form.get("Body") ?? undefined,
        twiml: form.get("Twiml") ?? undefined,
        callback: form.get("StatusCallback") ?? undefined,
      };
      (kind === "Message" ? messages : calls).push(sent);
      json(response, 201, { sid: sent.sid, status: "queued" });
      report(sent, kind, kind === "Message" ? ["sent", "delivered"] : ["ringing", "in-progress"]);
      return;
    }
    if (url.pathname === "/control/reply") {
      const { from, body: text } = JSON.parse(body) as { from: string; body: string };
      const answer = await webhook(`${publicUrl}/api/v1/twilio/sms`, [
        ["MessageSid", `SM${String(next++).padStart(32, "0")}`],
        ["From", from],
        ["To", messages.find((m) => m.to === from)?.from ?? ""],
        ["Body", text],
      ]);
      return json(response, 200, answer);
    }
    if (url.pathname === "/control/press") {
      const { call, digits } = JSON.parse(body) as { call: string; digits: string };
      const action = calls
        .find((c) => c.sid === call)
        ?.twiml?.match(/action="([^"]+)"/)?.[1]
        ?.replaceAll("&amp;", "&");
      if (!action) return json(response, 404, { error: "no such call" });
      return json(
        response,
        200,
        await webhook(action, [
          ["CallSid", call],
          ["Digits", digits],
        ]),
      );
    }
    json(response, 404, {});
  });
}).listen(port, "127.0.0.1");
