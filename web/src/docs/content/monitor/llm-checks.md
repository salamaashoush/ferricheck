---
summary: Monitor LLM inference endpoints for time to first token, token throughput, stream stalls, and structured output contracts.
---

An **LLM** check probes an AI inference endpoint on a schedule, measuring streaming latency and verifying that the model still produces valid responses. It works with hosted providers, internal gateways, and self-hosted OpenAI-compatible servers.

Open {% app path="/[org]/[project]/checks/new" %}New check{% /app %} and pick **LLM** to create one.

## Provider formats

Choose how ferricheck constructs the request payload and parses response chunks:

| Format                  | Endpoint example                                                     |
| ----------------------- | -------------------------------------------------------------------- |
| OpenAI Chat Completions | `https://api.openai.com/v1/chat/completions` (or compatible gateway) |
| Anthropic Messages      | `https://api.anthropic.com/v1/messages`                              |
| Custom JSON payload     | Any custom inference HTTP endpoint with a raw JSON request body      |

For OpenAI and Anthropic formats, configure the **Model**, optional **Max tokens** and **Temperature**, the **User prompt**, and an optional **System prompt**. Every prompt, payload, and header supports `{{NAME}}` project variables and secrets.

## Streaming latency and stall budgets

With **SSE streaming** enabled (recommended), ferricheck reads server-sent events incrementally and enforces:

- **Max TTFT (ms)**: maximum time to first token (`maxTtftMs`).
- **Min throughput (tok/s)**: minimum generation rate across the streamed completion (`minTokensPerSec`).
- **Max total latency (ms)**: end-to-end duration cap (`maxTotalMs`).
- **Stream stall timeout (ms)**: maximum idle gap between SSE chunks (`streamStallMs`, 500 ms to 300,000 ms) before aborting the run as stalled.

## Output assertions and JSON Schema

Verify response quality alongside availability:

- **Must contain**: required substrings (one per line) that must appear in the assembled assistant output.
- **Must not contain**: forbidden substrings (one per line), such as refusal phrases or error strings.
- **JSON Schema contract**: when provided under the **JSON Schema** tab, the assembled response must parse as valid JSON and satisfy the schema.

## Headers and TLS

Store provider credentials as project secrets under [Variables and environments](/docs/monitor/variables) and pass them in the **Headers** tab (for example `Authorization: Bearer {{OPENAI_API_KEY}}` or `x-api-key: {{ANTHROPIC_API_KEY}}`). Custom CA certificates and mTLS are supported under **TLS** for private inference clusters.
