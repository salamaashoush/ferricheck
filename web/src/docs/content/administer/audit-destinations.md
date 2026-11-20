---
summary: The audit log delivered to an S3-compatible bucket as an object an hour, or to Splunk's HTTP Event Collector.
---

Besides a webhook (see [Audit log](/docs/administer/audit-log)), the audit
log can be delivered to your own archive and SIEM. Add destinations under
Settings, Audit destinations, or with `POST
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

The URL of either destination is held to the rules every customer URL is:
no private, loopback or link-local address, and HTTPS. The secret is sealed
with the organization's data key and never shown again. Changing where it
is sent (a collector's `url`, a bucket's `endpoint`, `region`, `bucket` or
`pathStyle`) needs the secret given again, so the one held never goes to a
host it was not given for. Removing a destination drops what waits for it;
the server deletes those entries a batch at a time. Adding, changing,
testing and removing a destination is in the audit log.

## Plans

One destination comes with the Team plan, and five with Enterprise.
