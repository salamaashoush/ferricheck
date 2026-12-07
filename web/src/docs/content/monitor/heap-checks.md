---
summary: Automated V8 heap snapshot leak detection across repeated browser interactions, detached DOM counts, and growing classes.
---

A **Heap** check detects client-side memory leaks before users feel tab slowdowns or crashes. Each run loads a page in Chromium, takes a baseline V8 heap snapshot, repeats your action script for a configured number of iterations, forces garbage collection, takes a final heap snapshot, and compares the two.

Open {% app path="/[org]/[project]/checks/new" %}New check{% /app %} and pick **Heap** to configure one.

## How a heap run executes

1. **Navigate**: loads the target page URL (supports `{{NAME}}` variables and secrets) using the configured viewport or device preset.
2. **Setup script (optional)**: runs once before the baseline snapshot to sign in, dismiss banners, or warm caches. `page`, `context`, and `browser` are in scope.
3. **Baseline snapshot**: triggers GC and captures the initial V8 heap graph.
4. **Action script loop**: repeats your async JavaScript `iterations` times (between 1 and 50). `page`, `context`, `browser`, and the current `iteration` index are in scope.
5. **Final snapshot & diff**: forces GC again, captures the final heap snapshot, and computes retained byte growth, detached DOM nodes, duplicate string overhead, and per-class instance deltas.

```javascript
// Action script example: open and close a modal repeatedly
await page.getByRole("button", { name: "Open details" }).click();
await page.getByRole("dialog").waitFor({ state: "visible" });
await page.keyboard.press("Escape");
await page.getByRole("dialog").waitFor({ state: "hidden" });
```

## Leak budgets

Leave any budget blank to record the metric on each run without failing the check:

- **Max retained growth (bytes)**: fails when net retained heap growth (`final - baseline`) exceeds the limit (for example `5242880` for 5 MB).
- **Max detached DOM nodes**: fails when the final snapshot retains more detached DOM nodes than allowed (set `0` to catch every detached tree).
- **Max duplicate strings (bytes)**: caps total memory held by duplicated strings in the final heap.
- **Forbidden growing classes**: comma-separated V8 constructor or class names (such as `Detached HTMLElement`, `EventListener`, `Closure`) that must not show net positive retained growth across iterations.

{% callout tone="note" %}
Start with 5–10 iterations so transient JIT caches amortize out while keeping check duration short. If a page caches data on first render, run one warm-up cycle in the optional **Setup script** so the baseline snapshot reflects steady state.
{% /callout %}
