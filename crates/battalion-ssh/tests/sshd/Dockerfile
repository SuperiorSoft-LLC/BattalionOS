# CM-B1 test fixture: a throwaway sshd for battalion-ssh's integration tests. Never pushed anywhere.
FROM alpine:3
RUN apk add --no-cache openssh-server openssh-keygen busybox-extras
COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh && adduser -D -s /bin/sh bos && sed -i "s/^bos:!/bos:*/" /etc/shadow
EXPOSE 22
ENTRYPOINT ["/entrypoint.sh"]
