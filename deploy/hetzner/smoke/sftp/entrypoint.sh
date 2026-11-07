set -e
[ -f /etc/ssh/keys/ssh_host_ed25519_key ] || ssh-keygen -q -t ed25519 -N "" -f /etc/ssh/keys/ssh_host_ed25519_key
touch /etc/ssh/authorized/u123456
chmod 755 /etc/ssh/authorized && chmod 644 /etc/ssh/authorized/u123456
chown u123456:u123456 /box/home
exec /usr/sbin/sshd -D -e
