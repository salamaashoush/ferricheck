---
summary: Signed webhooks for incidents and changes, and how to verify them.
---

Requests follow [Standard Webhooks](https://www.standardwebhooks.com/):
`webhook-id` (the same on retries and replays; use it to deduplicate),
`webhook-timestamp` and `webhook-signature: v1,<base64>`, an HMAC-SHA256 of
`id.timestamp.body`. A secret starting `whsec_` is base64 and signs with its
decoded bytes, as the Standard Webhooks libraries expect; any other secret
signs with its own bytes. `X-Ferricheck-Signature: t=<unix>,v1=<hex>` (HMAC
of `t.body` with the secret's bytes) is still sent.

Rotate a secret from the channel's edit dialog or `POST
.../channels/{id}/rotate-secret`: the new secret is shown once, and for the
overlap (a day by default, at most a week) every request carries a
signature with each secret. A channel can also subscribe to events beyond
its routes: incidents for every check, checks created, updated and
deleted, runs failing and recovering, deploys and audit entries.

Alerts, Deliveries (at organization level, inside each project, and on
each channel's page) lists what was sent where, each attempt's status
code, latency and response, and the message as sent without credentials,
and sends one again under the same `webhook-id`. A delivery retries with
backoff for about two hours; one that gives up marks its channel Failing
until a delivery arrives, and the organization's owners and admins are
emailed once, never through the failing channel. An endpoint answering
`410 Gone` is switched off, with the reason shown.
