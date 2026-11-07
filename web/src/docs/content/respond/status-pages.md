---
summary: Public pages of your components' health, status reports, subscribers and custom domains.
---

Each status page is served at `/status/{slug}` on the public URL, and once
verified, at its custom domain's root. Verification looks up the domain
and accepts a CNAME naming the public URL's host, or, for an apex domain
behind a DNS host that flattens CNAMEs, addresses that are all the public
host's. Point the domain at the proxy in front of the web app; ferricheck
issues no certificates. With Caddy, on-demand TLS issues one per verified
domain on its first request, asking ferricheck first:

```json
{
  on_demand_tls {
    ask http://web:3000/api/v1/public/domains/check
  }
}

https:// {
  tls {
    on_demand
  }
  reverse_proxy web:3000
}
```

`domains/check?domain=` answers 200 only for a verified domain of a
published page, so nobody can make the proxy request certificates for
names of their choosing. The proxy must pass the `Host` header through
(Caddy does), since the web app routes by it.

Subscriber email goes through `FERRICHECK_SMTP_URL` from
`FERRICHECK_MAIL_FROM`, so publish SPF and DKIM for that sender's domain:
a page's subscribers are many strangers' inboxes, and mail failing either
lands in spam. Every message carries `List-Unsubscribe` and
`List-Unsubscribe-Post` (RFC 8058), which large mailbox providers require
of bulk senders. Deliveries are queued one per subscriber in
`status_deliveries` and sent by every replica's delivery loop; a failed
send is retried ten times over about eight and a half hours, and a webhook
subscriber still failing then is disabled and shows so in the page's
Subscribers tab.

Announced maintenance is moved along every 30 seconds, so a report starts
and completes within half a minute of its window. Public pages are cached
30 seconds per replica and marked cacheable as long by any CDN in front;
a change drops each replica's copy at once.
