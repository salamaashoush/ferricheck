---
summary: The audit log delivered to S3-compatible buckets, Splunk HEC, Datadog Logs, Elasticsearch/OpenSearch, or signed HTTPS webhooks.
---

Besides a webhook (see [Audit log](/docs/administer/audit-log)), the audit
log can be delivered continuously to your own archive and SIEM: S3-compatible
object storage, Splunk HTTP Event Collector, Datadog Logs HTTP Intake,
Elasticsearch or OpenSearch, or a signed NDJSON HTTPS webhook. Add
destinations under Settings, Audit destinations, or with `POST
/api/v1/orgs/{org}/audit-destinations`. Every entry written from then on is
delivered to each destination once, in the shape the export writes.

## An S3-compatible bucket

```json
{
  "name": "Archive",
  "secret": "<secret access key>",
  "config": {
    "kind": "s3",
    "region": "eu-west-1",
    "bucket": "acme-audit",
    "prefix": "ferricheck/",
    "accessKeyId": "AKIA...",
    "endpoint": "https://s3.example.com",
    "pathStyle": true
  }
}
```

Leave out `endpoint` for AWS; name it for any store that answers the S3
API, with `pathStyle` for those addressing the bucket in the path. Each
hour's entries become one gzipped JSON Lines object, written a couple of
minutes after the hour ends:

```
{prefix}{yyyy}/{mm}/{dd}/{HH}/{destination id}-0000.jsonl.gz
```

Hours are UTC. An entry committed after its hour was written goes into
the same hour's next part (`-0001`, ...). Objects are created with
`If-None-Match: *`, so none is ever rewritten; the key needs `s3:PutObject`
and `s3:GetObject` on the prefix. If a key already holds an object with
other content, the batch is written beside it, at the same key with the
batch's id before `.jsonl.gz`, and `audit_destination.object_clashed` in
the audit log names both.

## Splunk HTTP Event Collector

```json
{
  "name": "SIEM",
  "secret": "<HEC token>",
  "config": { "kind": "splunk", "url": "https://splunk.example.com:8088", "index": "audit" }
}
```

Turn on indexer acknowledgement for the token. Entries go in batches of up
to 500 events, each `{ "time", "source": "ferricheck", "sourcetype":
"ferricheck:audit", "event": <entry> }`, on a channel of each batch's own,
and count as delivered once Splunk acknowledges it indexed them. `index`,
`source` and `sourcetype` are optional. Splunk answers an acknowledgement
once, so it is recorded the moment it arrives. A batch Splunk took but has
not indexed after ten minutes is sent again, as Splunk advises, and each of
its events carries the indexed field `ferricheck_resent=true`, so a search
can tell a possible repeat.

## Datadog Logs HTTP Intake

```json
{
  "name": "Datadog SIEM",
  "secret": "<Datadog API key>",
  "config": {
    "kind": "datadog",
    "site": "datadoghq.com",
    "service": "ferricheck"
  }
}
```

Delivers batches to Datadog's Logs HTTP Intake v2 API for the configured
`site` (`datadoghq.com`, `datadoghq.eu`, `us3.datadoghq.com`,
`us5.datadoghq.com`, `ap1.datadoghq.com`, `ap2.datadoghq.com`, or
`ddog-gov.com`), sending the secret in `DD-API-KEY`. `service` is optional
and defaults to `ferricheck`.

## Elasticsearch / OpenSearch

```json
{
  "name": "Elastic audit",
  "secret": "<API key or bearer token>",
  "config": {
    "kind": "elastic",
    "url": "https://elastic.example.com:9200",
    "index": "ferricheck-audit"
  }
}
```

Streams entries through the cluster's `_bulk` API into the target `index`.
Each document carries its deterministic audit entry ID so retries remain
idempotent on the cluster side.

## Signed HTTPS webhook

```json
{
  "name": "Custom SIEM ingest",
  "secret": "<HMAC-SHA256 signing secret>",
  "config": {
    "kind": "webhook",
    "url": "https://siem.example.com/ingest/ferricheck"
  }
}
```

Posts newline-delimited JSON (`application/x-ndjson`) batches to your HTTPS
endpoint, signed with an HMAC-SHA256 signature computed from the configured
`secret` so receivers can verify authenticity before ingesting.

## Delivery

Entries are queued for each destination in the same transaction that
writes them, and leave the queue only when the destination has them. A
batch is fixed before it is sent, so sending it again after a failure or a
restart sends the same entries: an object already written with the same
content counts as delivered, and a Splunk batch whose answer was lost is
looked up by its acknowledgement before it is ever sent again. Failures are
retried with a wait growing from 30 seconds to an hour.

A destination failing for three days on end, or with more than 100,000
entries due and waiting (a bucket's entries are due once their hour is
closed, so a busy hour in progress counts for nothing), is paused: what waits for it is dropped, a gap names the
stretch it did not get and how many entries, the organization's owners are
told by email, and `audit_destination.paused` is in the audit log. Every
entry stays in the audit log itself, to export the gap from.

Each destination shows its state (delivering, failing, paused), why the
server paused it, entries waiting, its last error, the stretches it did not
get and the objects or batches it took last.
**Send a test entry** writes one entry made for the purpose at once (an
object under `{prefix}test/` for a bucket) and shows what the destination
answered.
A destination switched off is sent nothing from then until it is on
again: entries written meanwhile are not queued for it, and the stretch
shows as a gap. What waited before it was switched off is delivered once
it is on.

The URL of any destination is held to the rules every customer URL is:
no private, loopback or link-local address (unless allowed by your
self-hosted egress policy), and HTTPS. The secret is sealed
with the organization's data key and never shown again. Changing where it
is sent (a collector's `url`, a Datadog `site`, an Elastic `url` or `index`,
or a bucket's `endpoint`, `region`, `bucket` or
`pathStyle`) needs the secret given again, so the one held never goes to a
host it was not given for. Removing a destination drops what waits for it;
the server deletes those entries a batch at a time. Adding, changing,
testing and removing a destination is in the audit log.

## Plans

One destination comes with the Team plan, and five with Enterprise.
