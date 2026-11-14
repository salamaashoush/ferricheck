/// <reference types="node" />
import { createServer } from "node:http";

// The end-to-end stack's language model: answers the Messages API in the
// shapes the real one does. A draft gets a script that opens its start URL
// and checks the page has a title, or, for a goal that asks to pay with a
// real card, no script and why; a diagnosis says the application is broken.
// Usage is reported as the real API reports it, so the Usage page has
// something to show.
//   bun scripts/fake-model.ts <port>

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/fake-model.ts <port>");

type Request = { messages?: { content?: { type: string; text?: string }[] }[] };

function answer(text: string) {
  return {
    id: "msg_e2e",
    type: "message",
    role: "assistant",
    model: "claude-sonnet-5-5",
    content: [
      { type: "thinking", thinking: "", signature: "e2e" },
      { type: "text", text },
    ],
    stop_reason: "end_turn",
    stop_details: null,
    usage: {
      input_tokens: 1200,
      output_tokens: 300,
      cache_creation_input_tokens: 0,
      cache_read_input_tokens: 2000,
      iterations: [
        {
          type: "message",
          model: null,
          input_tokens: 1200,
          output_tokens: 300,
          cache_creation_input_tokens: 0,
          cache_read_input_tokens: 2000,
        },
      ],
    },
  };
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
    const first = (JSON.parse(body || "{}") as Request).messages?.[0]?.content ?? [];
    const prompt = first.map((block) => block.text ?? "").join("");
    const url = /Start URL: (\S+)/.exec(prompt)?.[1];
    response.setHeader("content-type", "application/json");
    if (!url) {
      const diagnosis = {
        category: "app_regression",
        summary: "The page answered 503, so users cannot reach it.",
        confidence: 0.8,
        repairedScript: null,
      };
      response.end(JSON.stringify(answer(JSON.stringify(diagnosis))));
      return;
    }
    const draft = /Goal: .*real card/.test(prompt)
      ? { script: null, summary: "The page sells nothing, so there is no payment to check." }
      : {
          script: `await page.goto(${JSON.stringify(url)});\nawait expect(page).toHaveTitle(/./);\n`,
          summary: "Opens the page and checks it has a title.",
        };
    response.end(JSON.stringify(answer(JSON.stringify(draft))));
  });
}).listen(port, "127.0.0.1");
