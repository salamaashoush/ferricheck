# A Storage Box: SFTP only, chrooted, /home the only writable directory,
# public keys only.
FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends openssh-server && rm -rf /var/lib/apt/lists/* \
 && useradd -M -d /home -s /usr/sbin/nologin u123456 && usermod -p "*" u123456 \
 && mkdir -p /box/home /etc/ssh/keys /run/sshd \
 && chown root:root /box && chmod 755 /box && chown u123456:u123456 /box/home
COPY sshd_config /etc/ssh/sshd_config
COPY entrypoint.sh /entrypoint.sh
EXPOSE 22
ENTRYPOINT ["/bin/sh", "/entrypoint.sh"]
