/// <reference types="node" />
import { createServer } from "node:http";

// The end-to-end stack's language model: answers the Messages API in the
// shapes the real one does, with scripted tool-use conversations for the
// built-in agent.
//
// An author run (its brief starts "Goal:") opens its start page, reads it,
// tests a script that opens the page and checks it has a title, waits for
// the test, proposes the check and finishes; a goal that asks to pay with a
// real card finishes at once, saying the site cannot do it. An incident run
// reads its incident, reports findings and finishes. A one-call diagnosis
// says the application is broken. Usage is reported as the real API reports
// it, so the run's cost and the Usage page have something to show.
//   bun scripts/fake-model.ts <port>

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/fake-model.ts <port>");

type Block = {
  type: string;
  text?: string;
  id?: string;
  name?: string;
  input?: Record<string, unknown>;
  tool_use_id?: string;
  content?: string;
};
type Message = { role: string; content: string | Block[] };
type Request = { messages?: Message[]; tools?: unknown[]; system?: { text?: string }[] };
type Call = [string, Record<string, unknown>];

const usage = {
  input_tokens: 1200,
  output_tokens: 300,
  cache_creation_input_tokens: 400,
  cache_read_input_tokens: 2000,
};

function reply(content: unknown[], stop: string) {
  return {
    id: "msg_e2e",
    type: "message",
    role: "assistant",
    model: "claude-sonnet-5-5",
    content,
    stop_reason: stop,
    stop_details: null,
    usage: { ...usage, iterations: [{ type: "message", model: null, ...usage }] },
  };
}

function text(content: string | Block[] | undefined): string {
  if (typeof content === "string") return content;
  return (content ?? []).map((block) => block.text ?? "").join("");
}

/** The text of the last result of `tool` the conversation carries. */
function resultOf(messages: Message[], tool: string): string {
  const blocks = messages.flatMap((message) => (Array.isArray(message.content) ? message.content : []));
  const call = blocks.filter((block) => block.type === "tool_use" && block.name === tool).at(-1);
  return blocks.find((block) => block.type === "tool_result" && block.tool_use_id === call?.id)?.content ?? "";
}

function calls(turn: number, list: Call[]) {
  return reply(
    [
      { type: "thinking", thinking: "", signature: "e2e" },
      { type: "text", text: "Working on it." },
      ...list.map(([name, input], index) => ({ type: "tool_use", id: `toolu_${turn}_${index}`, name, input })),
    ],
    "tool_use",
  );
}

function author(messages: Message[], turn: number) {
  const brief = text(messages[0]?.content);
  const url = /Start URL: (\S+)/.exec(brief)?.[1] ?? "";
  const location = /Location id for test_check: (\S+)/.exec(brief)?.[1] ?? "";
  const goal = /Goal: (.*)/.exec(brief)?.[1] ?? "";
  if (/real card/.test(goal))
    return calls(turn, [
      ["finish", { outcome: "cannot", summary: "The page sells nothing, so there is no payment to check." }],
    ]);
  const script = `await page.goto(${JSON.stringify(url)});\nawait expect(page).toHaveTitle(/./);\n`;
  const config = { script, style: "script" };
  switch (turn) {
    case 0:
      return calls(turn, [["browser_navigate", { url }]]);
    case 1:
      return calls(turn, [["browser_snapshot", {}]]);
    case 2:
      return calls(turn, [["test_check", { definition: { kind: "browser", config }, location_id: location }]]);
    case 3: {
      const queued = JSON.parse(resultOf(messages, "test_check") || "{}") as { jobId?: string };
      return calls(turn, [["wait_for_job", { id: queued.jobId, timeout_seconds: 90 }]]);
    }
    case 4:
      return calls(turn, [
        [
          "create_check",
          { check: { name: goal.slice(0, 80), kind: "browser", intervalSeconds: 900, locations: [location], config } },
        ],
      ]);
    default:
      return calls(turn, [
        ["finish", { outcome: "check_proposed", summary: "Opens the page and checks it has a title." }],
      ]);
  }
}

function incident(messages: Message[], turn: number) {
  const id = /\(([0-9a-f-]{36})\)/.exec(text(messages[0]?.content))?.[1];
  switch (turn) {
    case 0:
      return calls(turn, [["get_incident", { id }]]);
    case 1:
      return calls(turn, [
        [
          "report_findings",
          {
            category: "app_regression",
            confidence: 0.8,
            failed_step: "GET /",
            evidence: "The page answered 503.",
            summary: "The site is down for everyone; the check is right to fail.",
          },
        ],
      ]);
    default:
      return calls(turn, [["finish", { summary: "The application is down; nothing to repair in the check." }]]);
  }
}

createServer((request, response) => {
  if (request.method === "GET" && request.url === "/health") {
    response.end("ok");
    return;
  }
  let body = "";
  request.on("data", (chunk: Buffer) => {
    body += chunk.toString();
  });
  request.on("end", () => {
    const sent = JSON.parse(body || "{}") as Request;
    const messages = sent.messages ?? [];
    response.setHeader("content-type", "application/json");
    if (sent.tools) {
      const turn = messages.filter((message) => message.role === "assistant").length;
      const answer = text(messages[0]?.content).startsWith("Goal: ")
        ? author(messages, turn)
        : incident(messages, turn);
      response.end(JSON.stringify(answer));
      return;
    }
    if (sent.system?.[0]?.text?.startsWith("You route incidents")) {
      response.end(
        JSON.stringify(reply([{ type: "text", text: '{"relatedTo": null, "reason": "none alike"}' }], "end_turn")),
      );
      return;
    }
    const diagnosis = {
      category: "app_regression",
      summary: "The page answered 503, so users cannot reach it.",
      confidence: 0.8,
      repairedScript: null,
    };
    response.end(JSON.stringify(reply([{ type: "text", text: JSON.stringify(diagnosis) }], "end_turn")));
  });
}).listen(port, "127.0.0.1");
