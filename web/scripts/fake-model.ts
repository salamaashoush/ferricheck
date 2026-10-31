/// <reference types="node" />
import { createServer } from "node:http";

// The end-to-end stack's language model: answers the Messages API the way
// the AI author expects, with a script that opens the draft's start URL and
// checks the page has a title, so a draft's exploration, writing and test
// run end to end without a real model. Anything else it is asked, such as
// diagnosing a failed run, it refuses as a model that is down would.
//   bun scripts/fake-model.ts <port>

const [port] = process.argv.slice(2).map(Number);
if (!port) throw new Error("usage: bun scripts/fake-model.ts <port>");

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
    const prompt = String((JSON.parse(body || "{}") as { messages?: { content?: string }[] }).messages?.[0]?.content);
    const url = /Start URL: (\S+)/.exec(prompt)?.[1];
    response.setHeader("content-type", "application/json");
    if (!url) {
      response.statusCode = 503;
      response.end(JSON.stringify({ error: { message: "the end-to-end model only writes drafts" } }));
      return;
    }
    const script = `await page.goto(${JSON.stringify(url)});\nawait expect(page).toHaveTitle(/./);\n`;
    response.end(
      JSON.stringify({
        content: [{ type: "text", text: `Here it is:\n\`\`\`ts\n${script}\`\`\`\n` }],
      }),
    );
  });
}).listen(port, "127.0.0.1");
