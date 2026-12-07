---
summary: The fourteen kinds of check, how a check is scheduled and judged, and how to try one before saving it.
---

A check is one thing to watch and how: its kind and target, what it asserts, how often it runs and from which locations. Make one with **New check** in a project, from code with a `ferricheck.toml`, or through the API or an agent.

## Kinds

| Kind            | What it checks                                                                                                                                                          |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| HTTP            | One request: status, headers, body and timing assertions, following redirects.                                                                                          |
| Multistep API   | Requests in order, each able to read values from the answers before it.                                                                                                 |
| Heartbeat       | That a job you run pings ferricheck on time: `/ping/<token>` when it succeeds, `/ping/<token>/fail` when it knows it failed.                                            |
| Browser         | A journey in a real browser, written as a ferridriver script, recorded, or drafted by AI; see [Browser checks](/docs/monitor/browser-checks).                           |
| Performance     | A page load's Core Web Vitals and timings, with budgets.                                                                                                                |
| Accessibility   | An axe audit of a page, failing on more violations of each impact than you allow (by default, any critical or serious one).                                             |
| Audit           | A unified multi-category Lighthouse-style audit covering performance, accessibility, best practices, SEO, and security; see [Audit checks](/docs/monitor/audit-checks). |
| Heap            | A V8 heap snapshot diff across repeated browser actions to catch memory leaks and detached DOM nodes; see [Heap checks](/docs/monitor/heap-checks).                     |
| MCP             | A Streamable-HTTP Model Context Protocol check verifying server discovery, tool schemas, and ordered tool calls; see [MCP checks](/docs/monitor/mcp-checks).            |
| LLM             | An inference probe measuring TTFT, token throughput, stall timeouts, and output contracts; see [LLM checks](/docs/monitor/llm-checks).                                  |
| WebMCP          | A Chromium check inspecting in-page WebMCP tools, annotation invariants, and read-only calls; see [WebMCP checks](/docs/monitor/webmcp-checks).                         |
| TCP             | That a port accepts a connection, and how fast.                                                                                                                         |
| DNS             | What a name resolves to, for a record type, from the location's resolver or a nameserver you name.                                                                      |
| SSL certificate | A certificate's validity, its chain and how long until it expires.                                                                                                      |

## Try it before you save it

The check form's **Run test** (or Cmd+Enter in the script editor) runs the definition once at the locations you pick, without saving anything, and shows the result beside the form: the request and response, or for a browser, the steps, screenshots and the network log. From code, `ferricheck test` does the same for a file; through MCP, `test_check` and `wait_for_job`.

## Scheduling and locations

A check runs every interval at each of its locations in turn (round robin) or at all of them at once (parallel). Its first run starts as soon as it is saved. A run a location could not judge, because the location lost its runner or the browser failed to start, is retried elsewhere and never counts against the check; see [Runs not judged](/docs/monitor/unjudged-runs).

## Passing, degraded and failing

A run passes when every assertion holds. It is degraded when it passes but takes longer than the check's degraded threshold. A failed attempt can be retried, after a delay and optionally from another location, before the run counts as failed.

A check opens an incident after its failure threshold of consecutive failed runs, at as many locations as its location quorum asks, and resolves it after its recovery threshold of passes. Muting a check keeps it running and recording but tells no one.

## Saved views

The lists that filter (Checks, Runs, Incidents, Suite runs and Sessions) save what they show as a view: **Views**, **Save as a new view** keeps the list's filters, its sort and the columns chosen under **Columns** under a name. A view is yours alone, or shared with the project it was saved in, where everyone in the project finds it in their Views menu; a list across every project keeps views of your own. **Open the list on it** makes a view the one the list opens on when its address names nothing, for you alone. **Update** saves the list as it is set up now into the view open, **Copy link** gives an address that opens the view, and whoever saved a view, or an admin of its project, renames, shares or deletes it. Views are kept on the server (`/api/v1/orgs/{org}/views`), so they follow you to any browser; the audit log records `saved_view.created`, `.updated` and `.deleted`.
