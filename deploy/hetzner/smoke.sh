#!/bin/bash
# Runs the Hetzner control plane as Deploy on Hetzner sets it up, on this
# host, against stand-ins for everything outside it, and checks it end to
# end: the deploy bundle installed by ferricheck-host, every service's
# health, routing through Caddy, a client's address over IPv4 and IPv6,
# sign-up and its email through the outbox, a runner that runs a browser
# check in its sandbox and puts its artifacts straight into the Object
# Storage bucket, the heartbeat, backups to the Storage Box and to the
# offsite bucket (whose key cannot delete), and restores from each.
# Everything it made is removed when it ends.
#
#   sudo deploy/hetzner/smoke.sh <tag>
#
# The four images must be in this host's Docker as ferricheck-server:<tag>,
# ferricheck-runner:<tag>, ferricheck-web:<tag> and ferricheck-job:<tag>. It needs a disposable
# Linux host with systemd, Docker 27 or newer, jq, restic and openssl (a CI
# runner or a scratch VM): it is root, writes /etc/ferricheck and publishes
# 80, 443 and the stand-ins' ports. SMOKE_KEEP=1 leaves it all running.
set -euo pipefail

tag=${1:?usage: smoke.sh <image tag>}
here=$(cd "$(dirname "$0")" && pwd)
standins="$here/smoke"
domain=ferricheck.test
origin="https://$domain"
export SMOKE_WORK=/var/lib/ferricheck-smoke
failures=0
checks=0

[ "$(id -u)" = 0 ] || { echo "smoke.sh: run as root" >&2; exit 1; }
if [ -e /etc/ferricheck ] && [ ! -e /etc/ferricheck/.smoke ]; then
  echo "smoke.sh: /etc/ferricheck exists and is not a smoke run's; this is not a disposable host" >&2
  exit 1
fi
if docker volume ls -q --filter name='^ferricheck' | grep -q .; then
  echo "smoke.sh: ferricheck volumes exist from an earlier run; remove them first" >&2
  exit 1
fi
for image in ferricheck-server ferricheck-runner ferricheck-web ferricheck-job; do
  docker image inspect "$image:$tag" >/dev/null 2>&1 || { echo "smoke.sh: no image $image:$tag" >&2; exit 1; }
done

standin() { docker compose -f "$standins/standins.yaml" "$@"; }
runner() {
  docker compose -p ferricheck-runner --project-directory /opt/ferricheck/current/compose \
    --env-file "$SMOKE_WORK/runner.env" -f /opt/ferricheck/current/compose/runner.yaml \
    -f "$standins/runner.local.yaml" "$@"
}

# What a failed run leaves behind when SMOKE_EVIDENCE names a directory:
# the checks' logs, every container's, the host's units and the kernel's
# OOM kills and crashes, all gone once the stack is torn down.
evidence() {
  local dir=$1 container
  mkdir -p "$dir/containers"
  cp "$SMOKE_WORK"/check-*.log "$dir/" 2>/dev/null || true
  for container in $(docker ps -a --format '{{.Names}}'); do
    docker logs --timestamps "$container" >"$dir/containers/$container.log" 2>&1 || true
  done
  journalctl --no-pager -u 'ferricheck*' >"$dir/journal.log" 2>&1 || true
  dmesg --ctime 2>/dev/null | grep -iE 'oom|killed process|segfault|traps:' >"$dir/kernel.log" || true
  chmod -R a+rX "$dir"
}

cleanup() {
  local status=$?
  [ "$status" = 0 ] || [ -z "${SMOKE_EVIDENCE:-}" ] || evidence "$SMOKE_EVIDENCE"
  if [ "${SMOKE_KEEP:-}" = 1 ]; then
    echo "SMOKE_KEEP=1: everything stays up; $SMOKE_WORK holds the work files"
    return "$status"
  fi
  [ ! -x /usr/local/sbin/ferricheck-host ] || ferricheck-host compose down --volumes --remove-orphans >/dev/null 2>&1 || true
  docker volume rm ferricheck_caddy-data >/dev/null 2>&1 || true
  [ ! -f "$SMOKE_WORK/runner.env" ] || runner down --volumes --remove-orphans >/dev/null 2>&1 || true
  docker ps -aq --filter label=ferricheck.job | xargs -r docker rm -f >/dev/null 2>&1 || true
  standin down --volumes --remove-orphans >/dev/null 2>&1 || true
  local unit
  for unit in /etc/systemd/system/ferricheck.service /etc/systemd/system/ferricheck-backup-*.timer; do
    [ ! -e "$unit" ] || systemctl disable --now "${unit##*/}" >/dev/null 2>&1 || true
  done
  rm -f /etc/systemd/system/ferricheck.service /etc/systemd/system/ferricheck-backup*
  systemctl daemon-reload || true
  systemctl reset-failed 'ferricheck*' >/dev/null 2>&1 || true
  rm -rf /etc/ferricheck /opt/ferricheck /var/backups/ferricheck /var/lib/ferricheck-runner "$SMOKE_WORK" \
    /usr/local/sbin/ferricheck-host /usr/local/share/ca-certificates/ferricheck-smoke.crt
  update-ca-certificates --fresh >/dev/null 2>&1 || true
  sed -i '/# ferricheck-smoke$/d' /etc/hosts
  ip netns del ferricheck-smoke 2>/dev/null || true
  ip link del fcsmoke-host 2>/dev/null || true
  return "$status"
}
trap cleanup EXIT

check() {
  local label=$1 log
  shift
  checks=$((checks + 1))
  log="$SMOKE_WORK/check-$checks.log"
  if "$@" >"$log" 2>&1; then
    echo "ok   $label"
  else
    echo "FAIL $label ($log)"
    sed 's/^/     /' "$log" | tail -20
    failures=$((failures + 1))
  fi
}

# Waits up to $1 seconds for the rest of the line to succeed.
eventually() {
  local deadline=$((SECONDS + $1))
  shift
  until "$@"; do
    [ "$SECONDS" -lt "$deadline" ] || return 1
    sleep 3
  done
}

# The public URL as a client on this host reaches it.
public() { curl -sS --resolve "$domain:443:127.0.0.1" "$@"; }
status_of() { public -o /dev/null -w '%{http_code}' "$origin$1"; }

# The API as the account smoke.sh signs up, through Caddy and the web app.
api() {
  local method=$1 path=$2
  shift 2
  public -f -b "$SMOKE_WORK/cookies" -c "$SMOKE_WORK/cookies" -X "$method" -H "Origin: $origin" \
    -H 'content-type: application/json' "$@" "$origin$path"
}

psql_() { ferricheck-host compose exec -T postgres psql -U ferricheck -At -c "$1"; }

# The MinIO client against the stand-in buckets, as `root` or as the key
# the host holds for a bucket.
mc_() {
  local who=$1
  shift
  docker run --rm --network ferricheck-smoke_default --entrypoint sh "$minio" -c '
    case "$0" in
      root) mc alias set s3 http://s3:9000 smoke-root smoke-root-password ;;
      *) mc alias set s3 http://s3:9000 "$0-key" "$0-secret-of-the-stand-in" ;;
    esac >/dev/null && mc "$@"' "$who" "$@"
}
minio=$(sed -n 's/^ *image: \(cgr.dev\/chainguard\/minio@.*\)$/\1/p' "$standins/standins.yaml" | head -n 1)

echo "== Stand-ins"
rm -rf "$SMOKE_WORK"
mkdir -p "$SMOKE_WORK/ca" "$SMOKE_WORK/storagebox-keys" /etc/ferricheck
touch /etc/ferricheck/.smoke
chmod 700 /etc/ferricheck

# One authority signs Caddy's certificates (pre-seeded as its local CA) and
# the SMTP stand-in's; this host, the control plane and the runner trust it.
(
  cd "$SMOKE_WORK/ca"
  openssl ecparam -name prime256v1 -genkey -noout -out root.key
  openssl req -x509 -new -key root.key -sha256 -days 30 -subj "/CN=ferricheck smoke root" \
    -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign -out root.crt
  openssl ecparam -name prime256v1 -genkey -noout -out mail.key
  openssl req -new -key mail.key -subj /CN=mail.test -out mail.csr
  printf 'subjectAltName=DNS:mail.test\nextendedKeyUsage=serverAuth\n' >mail.ext
  openssl x509 -req -in mail.csr -CA root.crt -CAkey root.key -CAcreateserial -days 2 -sha256 \
    -extfile mail.ext -out mail.pem
  chmod 644 mail.key
) >/dev/null 2>&1
install -m 644 "$SMOKE_WORK/ca/root.crt" /etc/ferricheck/smoke-ca.pem
install -m 644 "$SMOKE_WORK/ca/root.crt" /usr/local/share/ca-certificates/ferricheck-smoke.crt
update-ca-certificates >/dev/null 2>&1
for name in "$domain" storagebox.test mail.test hc.test ferricheck-artifacts.objectstorage.test offsite.test; do
  echo "127.0.0.1 $name # ferricheck-smoke" >>/etc/hosts
done

standin up -d --build --wait --quiet-pull >"$SMOKE_WORK/standins.log" 2>&1 || { cat "$SMOKE_WORK/standins.log"; exit 1; }
standin run --rm s3-setup >>"$SMOKE_WORK/standins.log" 2>&1 || { cat "$SMOKE_WORK/standins.log"; exit 1; }
for image in ferricheck-server ferricheck-runner ferricheck-web ferricheck-job; do
  docker tag "$image:$tag" "localhost:5000/$image:$tag"
  docker push -q "localhost:5000/$image:$tag" >/dev/null
  docker rmi "localhost:5000/$image:$tag" >/dev/null
done
echo "ok   registry, Storage Box, Object Storage, offsite bucket, SMTP and healthchecks stand-ins"

echo "== The control plane host"
# Labelled as Compose labels its own, so the stack takes it as its volume.
docker volume create --label com.docker.compose.project=ferricheck --label com.docker.compose.volume=caddy-data \
  ferricheck_caddy-data >/dev/null
docker run --rm -q -v ferricheck_caddy-data:/data -v "$SMOKE_WORK/ca:/ca:ro" alpine:3 sh -c \
  'mkdir -p /data/caddy/pki/authorities/local && cp /ca/root.crt /ca/root.key /data/caddy/pki/authorities/local/'
echo controlplane >/etc/ferricheck/role
heartbeat="http://hc.test:8000/ping/smoke-key/ferricheck-heartbeat"
# The platform's public location, declared with its runner's key as
# production's is: made by the control plane when it starts.
location_key="fcl_$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
operator_key="fck_$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
cat >/etc/ferricheck/ferricheck.env <<EOF
FERRICHECK_VERSION=$tag
FERRICHECK_SERVER_IMAGE=localhost:5000/ferricheck-server
FERRICHECK_RUNNER_IMAGE=localhost:5000/ferricheck-runner
FERRICHECK_WEB_IMAGE=localhost:5000/ferricheck-web
FERRICHECK_JOB_IMAGE=localhost:5000/ferricheck-job
FERRICHECK_DOMAIN=$domain
ACME_EMAIL=ops@example.com
CADDY_GLOBAL_OPTIONS=local_certs
FERRICHECK_SECRET_KEY=$(openssl rand -base64 32)
POSTGRES_PASSWORD=$(openssl rand -hex 24)
FERRICHECK_STORAGE=s3://ferricheck-artifacts/artifacts
AWS_ENDPOINT=http://objectstorage.test:9000
AWS_REGION=fsn1
AWS_VIRTUAL_HOSTED_STYLE_REQUEST=true
AWS_ALLOW_HTTP=true
AWS_ACCESS_KEY_ID=artifacts-key
AWS_SECRET_ACCESS_KEY=artifacts-secret-of-the-stand-in
FERRICHECK_METRICS_TOKEN=$(openssl rand -hex 24)
FERRICHECK_SMTP_URL=smtp://relay-user:relay-pass%2Fwith%2Bchars@mail.test:587?tls=required
FERRICHECK_MAIL_FROM="ferricheck <alerts@$domain>"
FERRICHECK_SIGNUP=open
FERRICHECK_OPERATOR_ORG=ops
FERRICHECK_OPERATOR_HEARTBEAT_URL=$heartbeat
FERRICHECK_PUBLIC_LOCATIONS=smoke=$location_key
FERRICHECK_OPERATOR_API_KEY=$operator_key
EOF
cat >/etc/ferricheck/backup.env <<EOF
STORAGEBOX_HOST=storagebox.test
STORAGEBOX_PORT=2223
STORAGEBOX_USER=u123456
PGBACKREST_REPO1_CIPHER_PASS=$(openssl rand -base64 48)
RESTIC_PASSWORD=$(openssl rand -base64 48)
HC_PING_URL=http://hc.test:8000/ping/smoke-key
OFFSITE_ENDPOINT=http://offsite.test:9000
OFFSITE_REGION=fsn1
OFFSITE_BUCKET=ferricheck-offsite
OFFSITE_ACCESS_KEY_ID=offsite-key
OFFSITE_SECRET_ACCESS_KEY=offsite-secret-of-the-stand-in
OFFSITE_PASSWORD=$(openssl rand -base64 48)
EOF
chmod 600 /etc/ferricheck/*.env
install -m 600 "$standins/compose.local.yaml" /etc/ferricheck/compose.local.yaml

# As cloud-init's last step does.
mkdir -p /opt/ferricheck
"$here/user-data" bundle >"$SMOKE_WORK/bundle.tar.gz"
tar --no-same-owner -xzf "$SMOKE_WORK/bundle.tar.gz" -C "$SMOKE_WORK" hetzner/ferricheck-host
"$SMOKE_WORK/hetzner/ferricheck-host" install "$SMOKE_WORK/bundle.tar.gz" >"$SMOKE_WORK/install.log" 2>&1 \
  || { cat "$SMOKE_WORK/install.log"; exit 1; }
systemctl start ferricheck.service || { journalctl -u ferricheck.service --no-pager | tail -40; exit 1; }
echo "ok   bundle installed, ferricheck.service started the stack"

echo "== Services"
check "every unit and timer is enabled" bash -c '
  systemctl is-enabled ferricheck.service &&
  for job in base wal dump offsite check; do systemctl is-enabled "ferricheck-backup-$job.timer" || exit 1; done'
for service in postgres caddy controlplane-1 controlplane-2 gateway web; do
  check "$service is healthy or running" bash -c "
    state=\$(docker inspect -f '{{if .State.Health}}{{.State.Health.Status}}{{else}}{{.State.Status}}{{end}}' ferricheck-$service-1)
    echo \$state; [ \"\$state\" = healthy ] || [ \"\$state\" = running ]"
done
check "migrate finished" test "$(docker inspect -f '{{.State.ExitCode}}' ferricheck-migrate-1)" = 0
check "no local artifact store runs beside the bucket" bash -c '
  ! docker inspect ferricheck-storage-1 >/dev/null 2>&1 && ! docker inspect ferricheck-storage-bucket-1 >/dev/null 2>&1'

echo "== Routing through Caddy"
expect_status() {
  local want=$1 path=$2 got
  got=$(status_of "$path")
  echo "$path: $got"
  [ "$got" = "$want" ]
}
check "the web app answers its sign-in page" expect_status 200 /login
check "the docs answer /docs" expect_status 200 /docs/self-hosting/hetzner
check "the API answers directly through Caddy" expect_status 200 /api/v1/auth/providers
check "/install.sh is the CLI's installer" bash -c "
  curl -sS --resolve $domain:443:127.0.0.1 -D - -o $SMOKE_WORK/install.sh $origin/install.sh | grep -i '^content-type: text/x-shellscript' &&
  grep -q '$origin' $SMOKE_WORK/install.sh"
# /runner/ and /tunnel/ reach the replicas themselves: a refusal comes as
# the control plane's JSON, where the web app would send its sign-in page.
check "/runner/ goes to the control plane" bash -c "
  curl -sS --resolve $domain:443:127.0.0.1 -o $SMOKE_WORK/runner.json -w '%{http_code} %{content_type}\n' -X POST $origin/runner/v1/register | tee /dev/stderr | grep -qE '^4[0-9][0-9] application/json'"
check "/tunnel/ goes to the control plane" bash -c "
  curl -sS --resolve $domain:443:127.0.0.1 -o /dev/null -w '%{http_code} %{content_type}\n' $origin/tunnel/v1/socket | tee /dev/stderr | grep -qE '^4[0-9][0-9] application/json'"
check "a name Caddy does not serve gets no certificate" bash -c "
  ! curl -sS --max-time 5 --resolve unknown.example.org:443:127.0.0.1 https://unknown.example.org/ -o /dev/null"
check "/metrics is not served on the public URL" bash -c "
  code=\$(curl -sS --resolve $domain:443:127.0.0.1 -o /dev/null -w '%{http_code}' $origin/metrics); echo \$code; [ \$code != 200 ]"

echo "== Sign-up, the operator's organization, email"
email=smoke-admin@example.com
password="smoke $(openssl rand -hex 8)"
api POST /api/v1/auth/signup --data "{\"name\":\"Smoke Admin\",\"email\":\"$email\",\"password\":\"$password\"}" >/dev/null
me() { curl -sS --resolve "$domain:443:127.0.0.1" -b "$SMOKE_WORK/cookies" "$origin/api/v1/me"; }
check "signing up, even first, gives neither staff nor a place in ops" bash -c "
  $(declare -f me); domain=$domain origin=$origin SMOKE_WORK=$SMOKE_WORK
  me | tee /dev/stderr | jq -e '.user.isStaff == false and all(.organizations[]; .slug != \"ops\")'"
check "the declared operator key reaches the platform project the control plane made" bash -c "
  curl -sSf --resolve $domain:443:127.0.0.1 -H 'Authorization: Bearer $operator_key' $origin/api/v1/orgs/ops/projects/platform/checks >/dev/null"
mail_arrived() {
  curl -sS "http://127.0.0.1:8025/api/v1/search?query=to:$email" | tee "$SMOKE_WORK/mail.json" | jq -e '.messages_count >= 1'
}
check "the verification email went through the outbox to SMTP with STARTTLS and a login" eventually 60 mail_arrived
# Staff and the ops organization come only from the host, and only to a
# verified address.
verify_and_grant() {
  local id token
  id=$(jq -r '.messages[0].ID' "$SMOKE_WORK/mail.json")
  token=$(curl -sS "http://127.0.0.1:8025/api/v1/message/$id" | jq -r .Text | grep -o 'token=[A-Za-z0-9_-]*' | head -n 1)
  ! ferricheck-host operator grant "$email" --staff --role owner &&
    api POST /api/v1/auth/verify-email --data "{\"token\":\"${token#token=}\"}" >/dev/null &&
    ferricheck-host operator grant "$email" --staff --role owner &&
    me | tee /dev/stderr |
    jq -e '.user.isStaff == true and any(.organizations[]; .slug == "ops" and .role == "owner" and .plan == "enterprise")'
}
check "the host grants staff and ops to a verified address only" verify_and_grant

echo "== A runner and a browser check"
declared() {
  api GET /api/v1/orgs/ops/locations | tee "$SMOKE_WORK/locations.json" |
    jq -e '(.items // .)[] | select(.slug == "smoke" and .private == false and .isolation == "sandbox")'
}
check "the declared public location was made, sandboxed" declared
location=$(jq -r '(.items // .)[] | select(.slug == "smoke") | .id' "$SMOKE_WORK/locations.json")
cat >"$SMOKE_WORK/runner.env" <<EOF
FERRICHECK_VERSION=$tag
FERRICHECK_RUNNER_IMAGE=localhost:5000/ferricheck-runner
FERRICHECK_JOB_IMAGE=localhost:5000/ferricheck-job
FERRICHECK_URL=$origin
FERRICHECK_LOCATION_KEY=$location_key
FERRICHECK_SANDBOX_MEMORY_MB=1024
DOCKER_GID=$(stat -c %g /var/run/docker.sock)
EOF
runner up -d --wait --quiet-pull runner >"$SMOKE_WORK/runner-up.log" 2>&1 || { cat "$SMOKE_WORK/runner-up.log"; exit 1; }
check "the runner joined the location" eventually 120 bash -c "
  curl -sS --resolve $domain:443:127.0.0.1 -b $SMOKE_WORK/cookies $origin/api/v1/orgs/ops/locations/smoke/runners |
    tee /dev/stderr | jq -e '[(.items // .)[] | select(.status == \"online\")] | length >= 1'"
script=$(cat <<'EOF'
import { test, expect } from "@ferridriver/test";

test("the sign-in page", async ({ page }) => {
  await page.goto("https://ferricheck.test/login");
  await expect(page.getByRole("button", { name: "Sign in" })).toBeVisible();
});
EOF
)
# Chromium in the job does not take the smoke's authority, so the check
# accepts Caddy's certificate as it is.
check_body=$(jq -n --arg script "$script" --arg location "$location" '{
  name: "Sign-in page", kind: "browser", intervalSeconds: 60, locations: [$location],
  config: { script: $script, capture: { screenshot: "always" }, context: { ignoreHttpsErrors: true } } }')
check_id=$(api POST /api/v1/orgs/ops/projects/platform/checks --data "$check_body" | jq -r .id)
passed_run() {
  api GET "/api/v1/orgs/ops/projects/platform/checks/$check_id/runs" >"$SMOKE_WORK/runs.json" &&
    jq -e '[.items // . | .[] | select(.status == "passed")] | length >= 1' "$SMOKE_WORK/runs.json"
}
check "a browser check ran in the runner's sandbox and passed" eventually 240 passed_run
run_id=$(jq -r '[.items // . | .[] | select(.status == "passed")][0].id' "$SMOKE_WORK/runs.json")
check "its screenshot was stored and comes back through the API" bash -c "
  api() { curl -sSf --resolve $domain:443:127.0.0.1 -b $SMOKE_WORK/cookies \"\$@\"; }
  name=\$(api $origin/api/v1/orgs/ops/projects/platform/runs/$run_id | jq -r '[.artifacts[] | select(.name | endswith(\".png\"))][0].name')
  echo \$name; api -o $SMOKE_WORK/screenshot.png $origin/api/v1/orgs/ops/projects/platform/runs/$run_id/artifacts/\$name &&
  file $SMOKE_WORK/screenshot.png | grep -q 'PNG image'"
check "the runner put its artifacts straight into the bucket, by its virtual-hosted name" bash -c "
  ! docker logs ferricheck-runner-runner-1 2>&1 | grep 'direct upload failed'"
check "the bucket holds them under the storage URL's prefix" bash -c "
  $(declare -f mc_); minio=$minio; mc_ root ls --recursive s3/ferricheck-artifacts | tee /dev/stderr | grep -q ' artifacts/orgs/.*screenshot'"
heartbeat_pinged() { docker logs ferricheck-smoke-healthchecks-1 2>&1 | grep -q 'PING GET /ping/smoke-key/ferricheck-heartbeat'; }
check "a scheduled pass of the operator's check pinged the heartbeat" eventually 180 heartbeat_pinged

echo "== Client addresses"
# A client on a network of its own, with an IPv4 and an IPv6 address,
# reaching the published ports as one on the internet does: not through
# loopback, where Docker's proxy would stand in for it.
ip netns add ferricheck-smoke
ip link add fcsmoke-host type veth peer name fcsmoke-client
ip link set fcsmoke-client netns ferricheck-smoke
ip addr add 10.211.0.1/24 dev fcsmoke-host
ip -6 addr add fd00:211::1/64 dev fcsmoke-host nodad
ip link set fcsmoke-host up
ip netns exec ferricheck-smoke sh -c '
  ip addr add 10.211.0.2/24 dev fcsmoke-client && ip -6 addr add fd00:211::2/64 dev fcsmoke-client nodad &&
  ip link set fcsmoke-client up && ip link set lo up'
# A failed sign-in to the account above from each, which the audit log
# records with the client's address and the sign-in limit counts by it.
failed_login_from() {
  local address=$1 recorded=$2 key=$3
  ip netns exec ferricheck-smoke curl -sS -o /dev/null -w '%{http_code}\n' --cacert "$SMOKE_WORK/ca/root.crt" \
    --resolve "$domain:443:$address" -H "Origin: $origin" -H 'content-type: application/json' \
    --data "{\"email\":\"$email\",\"password\":\"wrong\"}" "$origin/api/v1/auth/login" | grep -qx 401 &&
    psql_ "SELECT count(*) FROM audit_log WHERE action = 'auth.login_failed' AND ip = '$recorded'" | tee /dev/stderr | grep -qvx 0 &&
    psql_ "SELECT key FROM rate_limits WHERE key = 'login:$key:$email'" | tee /dev/stderr | grep -q .
}
check "an IPv4 client's address reaches the audit log and the sign-in limit" \
  failed_login_from 10.211.0.1 10.211.0.2 10.211.0.2
check "an IPv6 client's address reaches the audit log and the sign-in limit" \
  failed_login_from '[fd00:211::1]' fd00:211::2 fd00:211::/64

echo "== Backups"
# The Storage Box takes the host's key as `install-ssh-key` would put it.
backup_init() {
  YES=1 ferricheck-host backup init >"$SMOKE_WORK/backup-init-1.log" 2>&1 && return 1
  grep -q install-ssh-key "$SMOKE_WORK/backup-init-1.log" &&
    cp /etc/ferricheck/backup/storagebox_ed25519.pub "$SMOKE_WORK/storagebox-keys/u123456" &&
    YES=1 ferricheck-host backup init
}
check "backup init asks for the host's key, then sets up both repositories" backup_init
check "the dump goes to restic" ferricheck-host backup dump
check "the dump and the artifacts go to the offsite bucket" ferricheck-host backup offsite
check "WAL reaches the archive" ferricheck-host backup wal
# Archiving failed until backup init, which must not have restarted Postgres.
check "Postgres never restarted as after a crash" bash -c "
  ! docker logs ferricheck-postgres-1 2>&1 | grep -E 'untracked child process|terminating any other active server processes'"
check "every job pinged its check at start and end" bash -c "
  for job in base dump offsite wal; do
    docker logs ferricheck-smoke-healthchecks-1 2>&1 | grep -q \"/ping/smoke-key/ferricheck-backup-\$job/start\" &&
    docker logs ferricheck-smoke-healthchecks-1 2>&1 | grep -q \"/ping/smoke-key/ferricheck-backup-\$job?create=1\" || { echo \"no pings for \$job\"; exit 1; }
  done"

offsite_encrypted() {
  mc_ root ls --recursive s3/ferricheck-offsite >"$SMOKE_WORK/offsite.txt" &&
    cat "$SMOKE_WORK/offsite.txt" && [ "$(wc -l <"$SMOKE_WORK/offsite.txt")" -ge 4 ] &&
    ! grep -qE 'ferricheck.dump|screenshot|orgs/' "$SMOKE_WORK/offsite.txt"
}
check "the offsite bucket holds them encrypted, names included" offsite_encrypted
offsite_object=$(awk '{ print $NF }' "$SMOKE_WORK/offsite.txt" | head -n 1)
check "the host's offsite key cannot delete" bash -c "
  $(declare -f mc_); minio=$minio
  ! mc_ offsite rm s3/ferricheck-offsite/$offsite_object && mc_ root stat s3/ferricheck-offsite/$offsite_object >/dev/null"
check "object lock keeps a version even from the bucket's owner" bash -c "
  $(declare -f mc_); minio=$minio
  version=\$(mc_ root ls --versions --json s3/ferricheck-offsite/$offsite_object | jq -r .versionId | head -n 1)
  ! mc_ root rm --version-id \$version s3/ferricheck-offsite/$offsite_object &&
  mc_ root stat --version-id \$version s3/ferricheck-offsite/$offsite_object >/dev/null"

echo "== Restore"
# A change after the moment restored to must be gone; everything before it
# must come back, the check and its stored screenshot included.
sleep 2
target=$(psql_ "SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') || '+00'")
sleep 2
api POST /api/v1/orgs/ops/projects/platform/checks --data "$(jq -n --arg location "$location" '{
  name: "After the restore point", kind: "http", intervalSeconds: 300, locations: [$location], enabled: false,
  config: { url: "https://example.com/" } }')" >/dev/null
psql_ "SELECT pg_switch_wal()" >/dev/null
check "WAL past the restore point reaches the archive" eventually 120 ferricheck-host backup wal
check "restore-db to the moment between the two changes" bash -c "YES=1 ferricheck-host restore-db '$target'"
check "the check made before the restore point came back" bash -c "
  psql_() { ferricheck-host compose exec -T postgres psql -U ferricheck -At -c \"\$1\"; }
  psql_ \"SELECT count(*) FROM checks WHERE id = '$check_id'\" | grep -qx 1"
check "the change after it is gone" bash -c "
  psql_() { ferricheck-host compose exec -T postgres psql -U ferricheck -At -c \"\$1\"; }
  psql_ \"SELECT count(*) FROM checks WHERE name = 'After the restore point'\" | grep -qx 0"
check "the account signs in on the restored database" bash -c "
  curl -sSf --resolve $domain:443:127.0.0.1 -H 'Origin: $origin' -H 'content-type: application/json' \
    --data '{\"email\":\"$email\",\"password\":\"$password\"}' $origin/api/v1/auth/login -o /dev/null"
# The Storage Box lost too: the night's dump from the offsite bucket.
api POST /api/v1/orgs/ops/projects/platform/checks --data "$(jq -n --arg location "$location" '{
  name: "After the dump", kind: "http", intervalSeconds: 300, locations: [$location], enabled: false,
  config: { url: "https://example.com/" } }')" >/dev/null
check "restore-dump brings back the night's dump from the offsite bucket" bash -c "YES=1 ferricheck-host restore-dump"
check "the check from before the dump is there, the one after it is not" bash -c "
  psql_() { ferricheck-host compose exec -T postgres psql -U ferricheck -At -c \"\$1\"; }
  psql_ \"SELECT count(*) FROM checks WHERE id = '$check_id'\" | grep -qx 1 &&
  psql_ \"SELECT count(*) FROM checks WHERE name = 'After the dump'\" | grep -qx 0"
screenshot_key=$(mc_ root ls --recursive s3/ferricheck-artifacts | awk '{ print $NF }' | grep screenshot | head -n 1)
restored_screenshot() {
  local name
  name=$(api GET "/api/v1/orgs/ops/projects/platform/runs/$run_id" | jq -r '[.artifacts[] | select(.name | endswith(".png"))][0].name') &&
    api GET "/api/v1/orgs/ops/projects/platform/runs/$run_id/artifacts/$name" -o "$SMOKE_WORK/restored.png" &&
    cmp "$SMOKE_WORK/screenshot.png" "$SMOKE_WORK/restored.png"
}
artifacts_restored() {
  mc_ artifacts rm "s3/ferricheck-artifacts/$screenshot_key" && ! restored_screenshot &&
    YES=1 ferricheck-host restore-artifacts && restored_screenshot
}
check "restore-artifacts puts back a screenshot the bucket lost" artifacts_restored

echo "== Memory ceilings"
check "every service has its ceiling, and Postgres goes last" bash -c '
  for pair in postgres:2147483648:-900 controlplane-1:1073741824:0 controlplane-2:1073741824:0 gateway:536870912:0 web:536870912:200 \
    caddy:536870912:-500 runner:536870912:-500; do
    name=${pair%%:*}; rest=${pair#*:}
    container=ferricheck-$name-1; [ $name = runner ] && container=ferricheck-runner-runner-1
    got=$(docker inspect -f "{{.HostConfig.Memory}}:{{.HostConfig.OomScoreAdj}}" $container)
    echo "$name $got"; [ "$got" = "$rest" ] || exit 1
  done'
# The web app made to run away: the kernel stops it inside its own ceiling,
# and Postgres, the replicas and the public URL never notice.
runaway_capped() {
  local before after code
  before=$(psql_ "SELECT pg_postmaster_start_time()")
  code=0
  docker exec ferricheck-web-1 bun -e 'const held = []; for (;;) held.push(Buffer.alloc(64 << 20, 1))' || code=$?
  echo "the runaway exited $code"
  after=$(psql_ "SELECT pg_postmaster_start_time()")
  [ "$code" = 137 ] && [ "$before" = "$after" ] &&
    (grep -E '^oom_kill [1-9]' "/sys/fs/cgroup/system.slice/docker-$(docker inspect -f '{{.Id}}' ferricheck-web-1).scope/memory.events" ||
      [ "$(docker inspect -f '{{.State.OOMKilled}}' ferricheck-web-1)" = "true" ]) &&
    eventually 60 bash -c "[ \$(curl -s -o /dev/null -w '%{http_code}' --resolve $domain:443:127.0.0.1 $origin/login) = 200 ]"
}
check "a runaway web app is stopped at its ceiling, and Postgres keeps running" runaway_capped

echo "== Memory in use"
mapfile -t stats_containers < <(docker ps -q --filter label=com.docker.compose.project=ferricheck --filter label=com.docker.compose.project=ferricheck-runner)
docker stats --no-stream --format '{{.Name}}\t{{.MemUsage}}\t{{.CPUPerc}}' "${stats_containers[@]}"

if [ "$failures" -gt 0 ]; then
  echo "$failures of $checks checks failed"
  exit 1
fi
echo "Every check passed ($checks)."
