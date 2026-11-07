---
summary: What an operator should know about isolation, egress and secrets.
---

- Leave `FERRICHECK_ALLOW_PRIVATE_TARGETS` off on runners in public
  locations. HTTP and TCP checks then refuse private addresses. Public
  locations run browser work only on sandboxed runners (see Sandboxes and
  public pools), whose jobs leave through a proxy of their own that
  resolves each name once and refuses private, loopback and link-local
  addresses, and have no other way out. On a runner without a sandbox,
  `FERRICHECK_EGRESS_PROXY=true` points every browser job at the same
  proxy, but a page or script can still go around it (a socket the proxy
  settings do not cover, a browser of its own), so such a runner must sit
  in a network with no route to anything private.
- Everything the control plane fetches from an address a customer chose
  goes through one client: webhooks and channels, OTLP collectors, web
  push, status subscribers, secret stores, OAuth client metadata, identity
  providers and CI issuers, and every endpoint their discovery documents
  name. It refuses private, loopback, link-local, NAT64 and 6to4 addresses,
  written as a name or as an address, and follows no redirect. A
  self-hosted install that alerts internal services sets
  `FERRICHECK_ALLOW_PRIVATE_EGRESS` to lift that. That client ignores `HTTPS_PROXY`,
  `HTTP_PROXY` and `ALL_PROXY`: a proxy resolves names itself, so the check
  would not see where a request went. The control plane's own calls (the
  Messages API, Stripe, sign-in with GitHub or Google) still use them. A
  network that lets the control plane out only through a proxy therefore
  cannot deliver to customers' addresses; there is no setting that routes
  that client through one.
- `/metrics` lists every pool and the platform's state, so it is never
  served unguarded. With `FERRICHECK_METRICS_TOKEN` the API's address
  answers it to a scraper sending `Authorization: Bearer <token>` and
  `401` to anyone else; with `FERRICHECK_METRICS_BIND` (`0.0.0.0:9464`) it
  is served on that address alone, which only the scraper's network should
  reach (the Helm chart does this). With neither it is not served. A
  runner's `/metrics` is on its own `FERRICHECK_RUNNER_LISTEN` address.
- Every response carries `X-Content-Type-Options: nosniff`,
  `X-Frame-Options: SAMEORIGIN` and a referrer policy, and HSTS when the
  public URL is HTTPS. The web app's pages add a content security policy
  that holds scripts, connections, frames and forms to its own origin and
  forbids framing by any other. Files a run produced (screenshots, videos,
  trace entries, visual baselines) are served under a `sandbox` policy, so
  one a job crafted as HTML renders in an origin of its own with no script.
  Session cookies are `HttpOnly`, `SameSite=Lax`, and `Secure` behind
  HTTPS.
- Rotate `FERRICHECK_SECRET_KEY` in two deploys, as Operator key rotation
  describes; an organization's own data key is rotated by its admins.
