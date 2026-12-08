---
summary: Per-key and per-organization budgets, and the headers that say where a client stands.
---

Every request with an API key counts against the key and against its
organization, whose budget all of its keys share; a browser session counts
against the person. Budgets are per minute and refill continuously (GCRA),
so a client that waits `Retry-After` is let through.

- Free: 300 per key, 600 per organization.
- Pro: 450 per key, 900 per organization.
- Team: 600 per key, 1200 per organization.
- Enterprise: 1200 per key, 6000 per organization.
- Browser sessions: 1200 per person on every plan.

Responses say where a client stands, per
[draft-ietf-httpapi-ratelimit-headers](https://datatracker.ietf.org/doc/draft-ietf-httpapi-ratelimit-headers/):

```text
RateLimit-Policy: "key";q=600;w=60, "org";q=1200;w=60
RateLimit: "key";r=412;t=38, "org";r=1007;t=12
```

`r` is what remains; `t` is the seconds until the quota is whole again, or,
once it is spent, until the next request is accepted. A refused request
answers `429` with `Retry-After` and costs nothing. An MCP tool call counts
each API request it makes, the `whoami` that finds its organization
included. Heartbeat pings are limited to 30 a minute per check.
