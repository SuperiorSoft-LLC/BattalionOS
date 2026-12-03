#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# CM-B4 simulated server: start its own dockerd, put the device's SSH key in bos's authorized_keys, run sshd.
set -e
ssh-keygen -A >/dev/null
B="$(getent passwd bos | cut -d: -f6)/.ssh"
mkdir -p /run/sshd "$B"
printf '%s\n' "${BOS_AUTHORIZED_KEY:-}" > "$B/authorized_keys"
chown -R bos:bos "$B"
chmod 700 "$B"
chmod 600 "$B/authorized_keys"
cat > /etc/ssh/sshd_config <<CFG
Port 22
PasswordAuthentication no
KbdInteractiveAuthentication no
PubkeyAuthentication yes
AllowTcpForwarding yes
PermitRootLogin no
UsePAM no
LogLevel VERBOSE
CFG
# cgroup v2 nesting (as docker:dind does): move our processes into a child group and delegate the controllers, so the
# inner engine can apply limits (a service's memory limit) to its containers.
if [ -f /sys/fs/cgroup/cgroup.controllers ]; then
  mkdir -p /sys/fs/cgroup/init
  xargs -rn1 < /sys/fs/cgroup/cgroup.procs > /sys/fs/cgroup/init/cgroup.procs 2>/dev/null || :
  sed -e 's/ / +/g' -e 's/^/+/' < /sys/fs/cgroup/cgroup.controllers > /sys/fs/cgroup/cgroup.subtree_control 2>/dev/null || :
fi
# The server's own Docker engine (a fresh one per container: /var/lib/docker is this container's volume).
dockerd --host=unix:///var/run/docker.sock >/var/log/dockerd.log 2>&1 &
i=0
until docker info >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -gt 120 ] && { echo "dockerd did not start"; tail -n 20 /var/log/dockerd.log; exit 1; }
  sleep 0.5
done
echo "bos-test-srv: dockerd ready"
exec /usr/sbin/sshd -D -e
