# Postgres with pgBackRest, which archives every WAL segment and takes the
# base backups (deploy/hetzner/compose.hetzner.yaml). The image's own
# apt source is the PostgreSQL project's, which packages pgBackRest.
FROM postgres:18
RUN apt-get update && apt-get install -y --no-install-recommends pgbackrest \
 && rm -rf /var/lib/apt/lists/* \
 && install -d -o postgres -g postgres -m 750 /var/spool/pgbackrest /var/log/pgbackrest /tmp/pgbackrest
