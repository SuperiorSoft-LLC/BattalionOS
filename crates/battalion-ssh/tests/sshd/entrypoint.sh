#!/bin/sh
# Host keys, a user CA, and an HTTP server on 127.0.0.1:18995 inside the container (reached only through direct-tcpip).
set -e
ssh-keygen -A >/dev/null
mkdir -p /etc/ssh/ca /etc/ssh/authorized_keys /www
[ -f /etc/ssh/ca/user_ca ] || ssh-keygen -q -t ed25519 -N '' -C bos-test-ca -f /etc/ssh/ca/user_ca
touch /etc/ssh/authorized_keys/bos
chmod 644 /etc/ssh/authorized_keys/bos
cat > /etc/ssh/sshd_config <<CFG
Port 22
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
AuthorizedKeysFile /etc/ssh/authorized_keys/%u
TrustedUserCAKeys /etc/ssh/ca/user_ca.pub
AllowTcpForwarding yes
PermitRootLogin no
LogLevel VERBOSE
CFG
echo 'hello from bos-test' > /www/hello.txt
mkdir -p /www/cgi-bin
cat > /www/cgi-bin/echo <<'CGI'
#!/bin/sh
echo "Content-Type: text/plain"
echo ""
echo "method=$REQUEST_METHOD"
cat
CGI
chmod +x /www/cgi-bin/echo
httpd -p 127.0.0.1:18995 -h /www
exec /usr/sbin/sshd -D -e
