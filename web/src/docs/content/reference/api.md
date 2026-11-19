---
summary: Every operation of the REST API, with the scope an API key needs for it, generated from the API's own OpenAPI document.
---

The API is what the web app, the CLI and the MCP server use. Everything they do, you can do with an HTTP client.

## Base URL and versions

Every path below starts with `/api/v1` on this host, {% var "origin" /%}. The OpenAPI document this reference is generated from is at `/api/openapi.json` on the same host; generate a client from it, or read it with any OpenAPI tool.

## Authentication

Send an API key as a bearer token:

```shell
curl {% var "origin" /%}/api/v1/orgs/{% var "org" /%}/projects \
  -H "Authorization: Bearer $FERRICHECK_API_KEY"
```

An organization's admins create keys under {% app path="/[org]/settings/api-keys" %}Settings, then API keys{% /app %}. A key holds a role, project memberships, or scopes, and each operation below names the scope it needs; a request outside the key's scopes answers 403 with the code `insufficient_scope`. Writing implies reading the same thing.

## Errors

A refused request answers with its status and one body:

```json
{ "error": { "code": "invalid", "message": "webhook URLs must use https", "field": "url" } }
```

`field` names the request field at fault, when one is. A message is written for logs; show it with a capital and a full stop.

## Lists

Every list answers one shape:

```json
{ "items": [{ "id": "..." }], "nextCursor": "..." }
```

`nextCursor` is set when more items follow. Send it back as `before` for the next page, with `limit` for its size (50 by default, at most 200); the list of checks takes it as `cursor` instead. A list that is always short answers whole, with `nextCursor` null.

The lists of runs (`.../runs`, `.../checks/{id}/runs`) hold every run for the first 30 days of the run history and, older than that, each check's failures, its passes that took a retry and the runs either side of each change of status ([Run history](/docs/administer/data-controls#run-history)). `.../checks/{id}/history` continues a check's list hour by hour, newest first: every run of each hour counted, with its uptime and latency percentiles, for the rest of the history.

## Retries and confirmations

A request that starts work or creates something takes an `Idempotency-Key` header: the same key and body within 24 hours answers the first response again instead of repeating the work. A change made with an API key that deletes or touches many things at once (a deploy that deletes checks, a bulk delete) answers 428 with its plan and a `confirmation` token; send the request again with the token once a person approves.

## Rate limits

Every response with an API key says where the key and its organization stand, in the `RateLimit-Policy` and `RateLimit` headers. A refused request answers 429 with `Retry-After` and costs nothing.
