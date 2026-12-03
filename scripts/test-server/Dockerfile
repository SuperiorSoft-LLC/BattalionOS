# SPDX-License-Identifier: MPL-2.0
# CM-B4 test fixture: a simulated small Linux VPS for the "Add server" end-to-end test. TEST ONLY, never pushed.
# - Debian slim with openssh-server (port 22, published by the caller on a random 127.0.0.1 port);
# - a login user `bos` in the docker group, key login only (authorized_keys from BOS_AUTHORIZED_KEY at start);
# - its OWN dockerd (Docker-in-Docker, needs --privileged). The design forbids dind only in production.
FROM debian:bookworm-slim
# Docker Engine from Docker's own apt repository (docker-ce), as a typical VPS runs it; Debian's docker.io is older.
RUN apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends openssh-server iptables procps ca-certificates curl \
 && install -m 0755 -d /etc/apt/keyrings \
 && curl -fsSL https://download.docker.com/linux/debian/gpg -o /etc/apt/keyrings/docker.asc \
 && echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian bookworm stable" > /etc/apt/sources.list.d/docker.list \
 && apt-get update \
 && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends docker-ce docker-ce-cli containerd.io \
 && rm -rf /var/lib/apt/lists/* \
 && update-alternatives --set iptables /usr/sbin/iptables-legacy \
 && update-alternatives --set ip6tables /usr/sbin/ip6tables-legacy \
 && useradd -m -s /bin/bash -G docker bos \
 && passwd -l bos >/dev/null \
 && sed -i 's/^bos:!/bos:*/' /etc/shadow
COPY entrypoint.sh /entrypoint.sh
# A Windows checkout may carry CRLF line ends; the shell needs LF.
RUN sed -i 's/\r$//' /entrypoint.sh && chmod 755 /entrypoint.sh
EXPOSE 22
VOLUME ["/var/lib/docker"]
ENTRYPOINT ["/entrypoint.sh"]
