#!/bin/sh
# The two buckets as the runbook makes them: the artifact store (Hetzner
# Object Storage, reached by its virtual-hosted name) with a key that may
# write and delete, and the offsite bucket (Backblaze B2) with object lock,
# a default retention, and a key that may write and read but not delete.
set -eu
mc alias set s3 http://s3:9000 "$MINIO_ROOT_USER" "$MINIO_ROOT_PASSWORD" >/dev/null
mc mb --ignore-existing s3/ferricheck-artifacts
mc mb --ignore-existing --with-lock s3/ferricheck-offsite
mc retention set --default COMPLIANCE 1d s3/ferricheck-offsite
for key in artifacts offsite; do
  mc admin user add s3 "$key-key" "$key-secret-of-the-stand-in"
  mc admin policy create s3 "$key" "/setup/$key-policy.json"
  mc admin policy attach s3 "$key" --user "$key-key" >/dev/null 2>&1 || true
done
