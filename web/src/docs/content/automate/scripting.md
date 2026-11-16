---
summary: Exit codes, JSON output, idempotency keys and confirmations, for scripts and agents.
---

- `POST` requests that start work or create something (run a check,
  batches, tests of unsaved definitions, create a check, agent runs, deploy,
  open an incident) take an `Idempotency-Key` header. The same key and body
  within 24 hours returns the first answer, marked `Idempotent-Replayed:
  true`, without doing the work again; the same key with a different body is
  refused with 422 (`idempotency_key_reused`), and one sent while the first
  is still running with 409 (`idempotency_key_in_flight`). A request that
  fails keeps no answer, so it can be retried with its key. Keys belong to
  one API key, or one user's sessions, in one organization; maintenance
  deletes them after 24 hours.
- `ferricheck trigger`, `deploy` and `test` send a key made for each
  invocation and retry with it when the control plane cannot be reached or
  fails on its side. `--idempotency-key` (or `FERRICHECK_IDEMPOTENCY_KEY`)
  sets it instead: give it the pipeline's run id and a rerun of the step
  returns the first batch rather than starting another.
- With an API key or an OAuth-connected agent, a deploy that deletes
  checks, a bulk delete, and a bulk pause of more than ten checks answer `428 confirmation_required` with the
  plan and a token, and change nothing until the same request comes back
  with the token as `confirmation`. Requests from the web app are not held:
  its dialogs are the confirmation.
- Every command takes `--output json` (or `FERRICHECK_OUTPUT=json`) and then
  prints one document on stdout, `{ "ok": true, "data": ..., "error": null }`
  or `{ "ok": false, "data": ..., "error": { "code": "...", "message": "..." } }`,
  with logs on stderr. The exit code is 0 on success, 2 when a deploy needs
  `--yes`, 3 when `ferricheck run` has no verdict, and 1 otherwise.
