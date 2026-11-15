---
summary: Paging people by SMS and voice call through Twilio, step by step: the number, its webhook and the settings.
---

Texts and calls are off until Twilio is configured. Without it nobody is
offered a phone number, rules by text or call, or the plan row that counts
them, and pages go by email and push as before.

## 1. Get a number

In the Twilio Console, buy a number that can send SMS and make voice calls
in the countries your people are in (Phone Numbers, Manage, Buy a number).
A US long code needs A2P 10DLC registration before carriers deliver its
texts; a toll-free number needs toll-free verification. Twilio's own
opt-out handling stays on: it answers STOP, START and HELP itself, and
ferricheck stops texting a number that sent STOP.

## 2. Point the number's messaging webhook at ferricheck

On the number's configuration page, under Messaging, set
**A message comes in** to a webhook, HTTP POST:

```
{public URL}/api/v1/twilio/sms
```

Replies to pages arrive there: a reply with the page's four-digit code
(or ACK for the latest page) acknowledges the incident as the person the
number belongs to. Voice needs nothing set on the number: each call carries
its own instructions, and the key pressed in it and every status come back
to URLs under `{public URL}/api/v1/twilio/pages/`.

Every request from Twilio is checked against its `X-Twilio-Signature`,
computed over the exact URL Twilio called. The public URL must therefore
be the address Twilio reaches the control plane at, through any proxy in
front of it.

## 3. Set the variables

| Variable             | Value                                                             |
| -------------------- | ----------------------------------------------------------------- |
| `TWILIO_ACCOUNT_SID` | The account SID, `AC` and 32 hex digits                           |
| `TWILIO_AUTH_TOKEN`  | The account's auth token; it signs the API calls and the webhooks |
| `TWILIO_FROM_NUMBER` | The number from step 1, in E.164 (`+15551234567`)                 |

All three are needed; with any missing the feature stays off. Restart the
control plane after setting them.

## What people see

Each person adds their number under Account, Paging, and enters the
six-digit code texted to it; only a verified number is texted or called,
and one number belongs to one account. Their paging rules then offer
**Text** and **Call** beside email and push. A call reads the incident out
and asks for 1 to acknowledge. A text that is not delivered, or a call that
is busy, unanswered or failed, appears on the incident's timeline from
Twilio's status callback.

Each plan includes a number of texts and calls a month across the
organization (the plans page lists them). Past it, pages that would be
texted or called go by email instead, and the delivery log says so.

## Limits Twilio sets

Twilio queues texts beyond a number's sending rate rather than refusing
them, and answers `429 Too Many Requests` when an account sends more API
requests at once than its concurrency allows. ferricheck retries a 429 or a
5xx with growing backoff, after `Retry-After` when Twilio sends one, and
gives up at once on anything else Twilio refuses, which then shows on the
incident's timeline.
