#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# SERVER-SETUP-1: put BattalionOS on a fresh Debian or Ubuntu x86_64 server, in one command (docs/server-install.md).
#
#   curl -fsSL <this file's raw url> | sh -s -- --bundle <bundle url> --sha256 <hex> --domain os.example.com     (signed in as root)
#   sudo sh install.sh --bundle ./bos-server-0.1.0-linux-x86_64.tar.gz [options]
#
# It looks first and changes nothing when the server is not ready (disk, ports, where the domain points): it says what to do, and the
# same line can be pasted again. Then, each step skipped when it is already done:
#   1. Docker Engine from Docker's own apt repository, when `docker` is missing (--no-docker skips it).
#   2. A system user `bos` (no login shell, home /var/lib/bos), in the `docker` group so the Services app can run sites.
#   3. The OS bundle (bos-server, the web shell, the bundled apps) under /opt/bos/<version>, /opt/bos/current pointing at it.
#   4. The owner's account: a random password made here, kept in /etc/bos/owner-password (bos only, 0600), never printed, never
#      sent anywhere. The server never shows a "create your account" page that a stranger could reach first.
#   5. A systemd service `bos-server`, listening on 127.0.0.1:8080 by default: it opens no port to the network.
#      PEER-UPDATE-1: and the units that apply a signed update a paired computer sends (bos-update.path, bos-update.service): the
#      server itself cannot change its own program. They take nothing but a package signed by the key this BattalionOS trusts.
#   6. Prints the address to sign in at, where the password is, and a pairing link + code for the desktop (when the address
#      can be paired with: https://, or http:// on loopback through an SSH tunnel).
#
# Options:
#   --bundle <url|file>   the OS bundle (packaging/server/make-bundle.sh makes it). Needed on the first install; an https url or a
#                         local file. Env: BOS_BUNDLE.
#   --sha256 <hex>        refuse a bundle whose SHA-256 differs (recommended with a url). Env: BOS_BUNDLE_SHA256.
#   --owner <name>        the owner's sign-in name (first install only; default: owner).
#   --listen <addr:port>  where bos-server listens (default 127.0.0.1:8080). Anything other than loopback is reachable from the
#                         network as plain http: put HTTPS in front first.
#   --public-url <url>    the address people and paired computers reach this server at (https://os.example.com), when HTTPS is
#                         already in front of the listen address.
#   --domain <name>       SERVER-SETUP-2: the OS's own https address on this server: a Caddy front (container bos-front) takes ports
#                         80/443 for <name> -> the OS, with a public certificate, and the OS listens on Docker's bridge address
#                         (not the network) so the front reaches it. <name> must already point at this server. The Services edge
#                         takes the front's place at Set up for sites (the front steps aside, the certificate is re-issued).
#   --email <addr>        with --domain: the address the certificate authority may send expiry notices to (optional).
#   --acme-ca <url>, --acme-ca-root <pem file>   with --domain: a test CA (Pebble) instead of Let's Encrypt, and its root.
#   --no-dns-check        with --domain: do not check that <name> points at this server.
#   --no-docker           do not install Docker, and keep bos out of the docker group (the Services app then cannot run sites here).
#                         Kept for later runs; --docker undoes it.
#   --no-pair             do not print a pairing code.
#   --uninstall           stop and remove the service and the program; keeps the data (/var/lib/bos), /etc/bos and Docker.
#   --purge               with --uninstall: also delete /var/lib/bos, /etc/bos, the front's certificates and the bos user. Docker stays.
#
# An older --bundle never replaces a newer BattalionOS (its data would not open): the installed one is kept.
# Env: BOS_MIN_DISK_MB, BOS_MIN_DISK_DOCKER_MB, BOS_LOW_MEMORY_MB, BOS_CERT_WAIT_S change the limits below.
#
# No secret is in this file or on its command line. Exit codes: 0 done, 1 a step failed (it says which), 2 bad arguments.
set -eu

PREFIX=/opt/bos
HOME_DIR=/var/lib/bos
ETC=/etc/bos
UNIT=/etc/systemd/system/bos-server.service
UPD_SERVICE=/etc/systemd/system/bos-update.service
UPD_PATH=/etc/systemd/system/bos-update.path
FRONT_UNIT=/etc/systemd/system/bos-front-address.service
FRONT_ADDRESS=/run/bos-front/address
USER_NAME=bos

bundle=${BOS_BUNDLE:-}
want_sha=${BOS_BUNDLE_SHA256:-}
owner=owner
listen=127.0.0.1:8080
public_url=
domain=
email=
acme_ca=
acme_ca_root=
listen_set=0
docker=
dns_check=1
pair=1
uninstall=0
purge=0

# What a server needs: MB free where the program and its data go, MB free where Docker keeps its images when sites can run here, and the
# memory under which the installer advises more.
min_disk=${BOS_MIN_DISK_MB:-300}
min_disk_docker=${BOS_MIN_DISK_DOCKER_MB:-3000}
low_memory=${BOS_LOW_MEMORY_MB:-1800}
# How long the domain's certificate may take before this script says what is wrong.
cert_wait=${BOS_CERT_WAIT_S:-90}

say() { printf '%s\n' "bos-install: $*"; }
told=0
die() { told=1; printf '%s\n' "bos-install: $*" >&2; exit 1; }
# SERVER-READY-1: no failure is silent. $stage is what the script is doing; any command that fails ends here.
stage="starting"
work=
ended() {
  rc=$?
  [ -z "$work" ] || rm -rf "$work"
  [ "$rc" = 0 ] || [ "$told" = 1 ] || printf '%s\n' "bos-install: stopped while $stage (see the line above, if there is one). Nothing after that was done. Once it is fixed, run the same line again: it goes on from here." >&2
}
trap ended EXIT
# SEC-REVIEW-1: $HOME_DIR belongs to the server's user, who could leave a link there: a file in it is read and written as that user,
# never as root. home_write <file>: stdin becomes the file (0600), put in place by one rename.
as_bos() { runuser -u "$USER_NAME" -- "$@"; }
home_write() { as_bos sh -c 'umask 077; rm -f -- "$1.new"; cat > "$1.new" && mv -f -- "$1.new" "$1"' sh "$1"; }
# Written out, not read from this file: with `curl ... | sh` there is no file to read.
help() {
  cat <<'EOF'
BattalionOS server installer. Signed in as root on a Debian 12+ or Ubuntu 24.04+ server (x86_64):

  curl -fsSL <address of install.sh> | sh -s -- --bundle <https address> --sha256 <hex> --domain os.example.com

  --bundle <url|file>    the BattalionOS package (needed the first time)
  --sha256 <hex>         its checksum: anything else is refused
  --domain <name>        this server's own https address; the name must point at this server first
  --email <address>      where the certificate authority may write to (optional)
  --owner <name>         your sign-in name (default: owner)
  --public-url <url>     when https is already in front of this server, instead of --domain
  --listen <addr:port>   where it listens (default 127.0.0.1:8080)
  --no-docker, --docker  without or with Docker (without: no sites on this server); kept for later runs
  --no-dns-check         do not check where the domain points
  --no-pair              print no pairing link
  --uninstall [--purge]  remove BattalionOS; --purge also deletes its data
EOF
}
bad() { told=1; printf '%s\n' "bos-install: $*. All options: the same line with --help" >&2; exit 2; }

# Everything runs from main, called on the last line: piped from curl, sh would otherwise run the lines as they arrive, and a connection
# that breaks off would leave half an install.
main() {
while [ $# -gt 0 ]; do
  case "$1" in
    --bundle) [ $# -ge 2 ] || bad "$1 needs a value after it"; bundle=$2; shift 2 ;;
    --sha256) [ $# -ge 2 ] || bad "$1 needs a value after it"; want_sha=$2; shift 2 ;;
    --owner) [ $# -ge 2 ] || bad "$1 needs a value after it"; owner=$2; shift 2 ;;
    --listen) [ $# -ge 2 ] || bad "$1 needs a value after it"; listen=$2; listen_set=1; shift 2 ;;
    --domain) [ $# -ge 2 ] || bad "$1 needs a value after it"; domain=$2; shift 2 ;;
    --email) [ $# -ge 2 ] || bad "$1 needs a value after it"; email=$2; shift 2 ;;
    --acme-ca) [ $# -ge 2 ] || bad "$1 needs a value after it"; acme_ca=$2; shift 2 ;;
    --acme-ca-root) [ $# -ge 2 ] || bad "$1 needs a value after it"; acme_ca_root=$2; shift 2 ;;
    --public-url) [ $# -ge 2 ] || bad "$1 needs a value after it"; public_url=${2%/}; shift 2 ;;
    --no-docker) docker=0; shift ;;
    --no-pair) pair=0; shift ;;
    --uninstall) uninstall=1; shift ;;
    --purge) purge=1; shift ;;
    --no-dns-check) dns_check=0; shift ;;
    --docker) docker=1; shift ;;
    -h|--help) help; exit 0 ;;
    *) bad "unknown option $1" ;;
  esac
done

[ "$(id -u)" = 0 ] || die "this needs root: sign in to the server as root and paste the line again, or put sudo before sh in it"
case "$owner" in *[!a-z0-9._-]*|'') die "--owner: lower-case letters, digits, '.', '_' and '-' only" ;; esac
case "$listen" in *:[0-9]*) ;; *) die "--listen: an address and port, e.g. 127.0.0.1:8080" ;; esac
case "$public_url" in ''|https://*|http://127.0.0.1:*|http://localhost:*) ;; *) die "--public-url: https://<address> (plain http only on loopback)" ;; esac

# What people paste: https://OS.Example.com/ is os.example.com.
domain=$(printf '%s' "$domain" | tr 'A-Z' 'a-z' | sed 's|^https\{0,1\}://||; s|/*$||; s|\.$||')
case "$domain" in ''|*[!a-z0-9.-]*|.*|*.|-*) [ -z "$domain" ] || die "--domain: a lower-case DNS name, e.g. os.example.com" ;; esac
case "$email" in *[!A-Za-z0-9@._+-]*) die "--email: an address" ;; esac
case "$acme_ca" in ''|https://*) ;; *) die "--acme-ca: an https:// directory url" ;; esac
# aac5fac0: --no-docker is kept, so a later line without it neither installs Docker nor puts bos in its group.
if [ -z "$docker" ]; then
  docker=1
  if [ "$uninstall" = 0 ] && grep -q '^BOS_NO_DOCKER=1$' "$ETC/bos.env" 2>/dev/null; then docker=0; fi
fi
[ -z "$domain" ] || [ "$docker" = 1 ] || die "--domain needs Docker (the https address is a container), and this server is set up without it: leave out --no-docker, or add --docker if an earlier run had it"

# ---- uninstall ------------------------------------------------------------------------------------------------------------
if [ "$uninstall" = 1 ]; then
  if command -v systemctl >/dev/null 2>&1; then
    systemctl disable --now bos-update.path bos-update.service >/dev/null 2>&1 || true
    systemctl disable --now bos-server >/dev/null 2>&1 || true
    systemctl disable --now bos-front-address >/dev/null 2>&1 || true
  fi
  rm -f "$UNIT" "$UPD_SERVICE" "$UPD_PATH" "$FRONT_UNIT"
  command -v systemctl >/dev/null 2>&1 && systemctl daemon-reload || true
  rm -rf "$PREFIX"
  sites=
  if command -v docker >/dev/null 2>&1; then
    docker rm -f bos-front >/dev/null 2>&1 || true
    sites=$(docker ps -a --filter name='^bos-[0-9a-f]{8}-' --format '{{.Names}}' 2>/dev/null | tr '\n' ' ' || true)
  fi
  say "removed the bos-server service and $PREFIX"
  if [ "$purge" = 1 ]; then
    rm -rf "$HOME_DIR" "$ETC"
    if command -v docker >/dev/null 2>&1; then docker volume rm bos-front-data bos-front-config >/dev/null 2>&1 || true; fi
    id "$USER_NAME" >/dev/null 2>&1 && userdel "$USER_NAME" 2>/dev/null || true
    say "purged $HOME_DIR, $ETC and the $USER_NAME user (Docker stays)"
  else
    say "kept the data in $HOME_DIR and the account in $ETC (--uninstall --purge deletes them)"
  fi
  if [ -n "$sites" ]; then
    say "your sites are still here and still running, with their content: $sites"
    say "they keep ports 80 and 443. Remove sites in Services before uninstalling; now: docker rm -f <name>, and their data: docker volume ls"
  fi
  exit 0
fi

# ---- the system -----------------------------------------------------------------------------------------------------------
[ -r /etc/os-release ] || die "no /etc/os-release: this installer is for Debian or Ubuntu"
# shellcheck disable=SC1091
. /etc/os-release
case "${ID:-}" in debian|ubuntu) ;; *) die "this installer is for Debian or Ubuntu (found '${ID:-unknown}')" ;; esac
[ "$(uname -m)" = x86_64 ] || die "this installer is for x86_64 (found $(uname -m))"
command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] || die "systemd is not running: bos-server runs as a systemd service"

# ---- is this server ready? Nothing is changed before this is answered ------------------------------------------------------
stage="looking at this server"
work=$(mktemp -d)
getkey() { sed -n "s/^$1=//p" "$ETC/bos.env" 2>/dev/null | head -n 1; }
had_domain=$(getkey BOS_FRONT_DOMAIN)
again="then paste the same line again"

free_mb() { d=$1; while [ ! -d "$d" ]; do d=$(dirname "$d"); done; df -Pk "$d" | awk 'NR == 2 { print int($4 / 1024) }'; }
for d in "$PREFIX" "$HOME_DIR"; do
  n=$(free_mb "$d")
  [ "$n" -ge "$min_disk" ] || die "only $n MB of disk is free for $d, and BattalionOS needs $min_disk MB. Free some space or take a larger disk, $again"
done
if [ "$docker" = 1 ]; then
  n=$(free_mb /var/lib/containerd)
  m=$(free_mb /var/lib/docker)
  [ "$m" -ge "$n" ] || n=$m
  if [ "$n" -lt "$min_disk_docker" ]; then
    # A server that has Docker already is running: say it, do not stop an update over it.
    command -v docker >/dev/null 2>&1 || die "only $n MB of disk is free, and Docker with a first site needs about $min_disk_docker MB. Free some space or take a larger disk, $again (--no-docker needs less, but then this server runs no sites)"
    say "note: only $n MB of disk is free. A new site with its database takes up to $min_disk_docker MB"
  fi
fi
mem=$(awk '/^MemTotal:/ { print int($2 / 1024) }' /proc/meminfo)
swap=$(awk '/^SwapTotal:/ { print int($2 / 1024) }' /proc/meminfo)
# A rented container may have less than the machine it runs on.
cap=$(cat /sys/fs/cgroup/memory.max 2>/dev/null || true)
case "$cap" in ''|*[!0-9]*) ;; *) cap=$((cap / 1048576)); [ "$cap" -ge "$mem" ] || mem=$cap ;; esac
if [ "$docker" = 1 ] && [ "$mem" -lt "$low_memory" ]; then
  say "note: this server has $mem MB of memory and $swap MB of swap. That runs BattalionOS and one small site; take 2 GB or more for two sites"
fi

# Who listens on port $1 here: a container's name, a program's name, "another program", or nothing.
holder() {
  cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | awk -v p="$(printf ':%04X' "$1")" '$4 == "0A" && substr($2, length($2) - 4) == p { f = 1 } END { exit !f }' || return 0
  h=$(docker ps --filter "publish=$1" --format '{{.Names}}' 2>/dev/null | head -n 1 || true)
  if [ -n "$h" ]; then printf 'container %s' "$h"; return 0; fi
  h=$(ss -Hltnp "sport = :$1" 2>/dev/null | sed -n 's/.*users:(("\([^"]*\)".*/\1/p' | head -n 1 || true)
  printf '%s' "${h:-another program}"
}
is_edge() { printf '%s' "$1" | grep -Eq '^container bos-[0-9a-f]{8}-'; }
for p in 80 443; do
  [ "$docker" = 1 ] || break
  h=$(holder "$p")
  if [ -z "$h" ] || [ "$h" = "container bos-front" ] || is_edge "$h"; then continue; fi
  case "$h" in container*) how="docker stop ${h#container }" ;; "another program") how="" ;; *) how="if it is a service: systemctl disable --now $h" ;; esac
  if [ -n "$domain$had_domain" ]; then
    die "port $p is in use by $h. The https address needs ports 80 and 443. Stop that program${how:+ ($how)}, $again"
  fi
  say "note: port $p is in use by $h. Sites need ports 80 and 443: stop it before you make one${how:+ ($how)}"
done

public4() { case "$1" in ''|*:*|0.*|10.*|127.*|169.254.*|192.168.*|172.1[6-9].*|172.2[0-9].*|172.3[01].*|100.6[4-9].*|100.[7-9][0-9].*|100.1[01][0-9].*|100.12[0-7].*) return 1 ;; esac; }
my_ip=$(ip -4 route get 192.0.2.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' | head -n 1 || true)
public4 "$my_ip" || my_ip=
if [ -n "$domain" ] && [ "$domain" != "$had_domain" ] && [ "$dns_check" = 1 ]; then
  stage="checking where $domain points"
  points=$(getent ahosts "$domain" 2>/dev/null | awk '{ print $1 }' | sort -u || true)
  value="this server's public address"
  [ -z "$my_ip" ] || value=$my_ip
  record="At the company you bought the domain from, in its DNS settings, set an A record for $domain with the value $value"
  [ -n "$points" ] || die "$domain does not point anywhere yet. $record, wait a few minutes, $again"
  # A name in this server's own hosts file (its host name) says nothing about the DNS.
  points=$(printf '%s\n' "$points" | grep -Ev '^(127\.|::1$)' || true)
  if [ -n "$points" ] && [ -n "$my_ip" ] && ! printf '%s\n' "$points" | grep -Fxq "$my_ip"; then
    die "$domain points at $(printf '%s' "$points" | tr '\n' ' '| sed 's/ $//'), and this server is $my_ip. $record (with Cloudflare: 'DNS only', not proxied), wait a few minutes, $again. Sure it is right? Add --no-dns-check"
  fi
  for a in $(printf '%s\n' "$points" | grep ':' || true); do
    ip -6 -o addr show scope global 2>/dev/null | grep -Fq " $a/" || say "note: $domain also has an AAAA record, $a, which is not this server: the certificate may fail until you remove it"
  done
fi

# ---- the tools this script needs -------------------------------------------------------------------------------------------
# A new server installs its own updates right after its first start, and apt waits for nobody: wait for it, up to 10 minutes.
apt_run() {
  i=0
  until DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=10 "$@" > "$work/apt.log" 2>&1; do
    grep -Eqi 'could not get lock|unable to (acquire|lock)|is held by process' "$work/apt.log" && [ "$i" -lt 60 ] || { tail -n 5 "$work/apt.log" >&2; return 1; }
    [ "$i" -gt 0 ] || say "the server is installing its own updates: waiting for it to finish (up to 10 minutes)"
    i=$((i + 1))
    sleep 10
  done
}
apt_ready=0
apt_install() {
  stage="installing $*"
  if [ "$apt_ready" = 0 ]; then apt_run update -qq || die "the list of packages cannot be read (apt-get update): check this server's internet connection, $again"; apt_ready=1; fi
  apt_run install -y -qq --no-install-recommends "$@" || die "apt could not install: $*"
}
missing=
for t in curl tar sha256sum; do command -v "$t" >/dev/null 2>&1 || missing="$missing $t"; done
[ -e /etc/ssl/certs/ca-certificates.crt ] || missing="$missing ca-certificates"
if [ -n "$missing" ]; then
  say "installing:$missing"
  # shellcheck disable=SC2046
  apt_install $(printf '%s' "$missing" | sed 's/sha256sum/coreutils/') ca-certificates
fi

# ---- 1. Docker Engine ----------------------------------------------------------------------------------------------------
if [ "$docker" = 1 ]; then
  if command -v docker >/dev/null 2>&1; then
    say "Docker is installed ($(docker --version 2>/dev/null | head -n 1))"
  else
    say "installing Docker Engine from Docker's apt repository (download.docker.com/linux/$ID)"
    stage="adding Docker's package source"
    install -m 0755 -d /etc/apt/keyrings
    curl -fsSL "https://download.docker.com/linux/$ID/gpg" -o /etc/apt/keyrings/docker.asc || die "Docker's site cannot be reached (download.docker.com): check this server's internet connection, $again"
    chmod a+r /etc/apt/keyrings/docker.asc
    printf 'deb [arch=%s signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/%s %s stable\n' \
      "$(dpkg --print-architecture)" "$ID" "${VERSION_CODENAME:?no VERSION_CODENAME in /etc/os-release}" > /etc/apt/sources.list.d/docker.list
    apt_ready=0
    apt_install docker-ce docker-ce-cli containerd.io
  fi
  stage="starting Docker"
  systemctl enable --now docker >/dev/null 2>&1 || die "Docker is installed but its service does not start (journalctl -u docker)"
  docker info >/dev/null 2>&1 || die "Docker does not answer (journalctl -u docker)"
fi

# ---- 2. the bos user ------------------------------------------------------------------------------------------------------
stage="making the $USER_NAME user"
if ! id "$USER_NAME" >/dev/null 2>&1; then
  useradd --system --home-dir "$HOME_DIR" --shell /usr/sbin/nologin "$USER_NAME"
  say "made the system user $USER_NAME"
fi
# aac5fac0: whoever is in the docker group is root in practice, so --no-docker keeps bos out, also where Docker is already installed.
in_docker() { id -nG "$USER_NAME" | tr ' ' '\n' | grep -qx docker; }
if [ "$docker" = 1 ]; then
  usermod -aG docker "$USER_NAME"
elif in_docker; then
  gpasswd -d "$USER_NAME" docker >/dev/null
  say "took $USER_NAME out of the docker group (--no-docker): Services cannot run sites here until you run this with --docker"
fi
install -d -m 0700 -o "$USER_NAME" -g "$USER_NAME" "$HOME_DIR"
install -d -m 0750 -o root -g "$USER_NAME" "$ETC"

# ---- 3. the bundle --------------------------------------------------------------------------------------------------------
if [ -z "$bundle" ]; then
  [ -x "$PREFIX/current/bin/bos-server" ] || die "--bundle <url or file> is needed on the first install"
  say "no --bundle: keeping the installed $(readlink "$PREFIX/current" 2>/dev/null || echo version)"
else
  stage="getting the BattalionOS package"
  case "$bundle" in
    https://*) say "downloading $bundle"; curl -fsSL --proto '=https' "$bundle" -o "$work/bundle.tar.gz" || die "the package cannot be downloaded from $bundle: check the address and this server's internet connection, $again" ;;
    http://*|ftp://*) die "--bundle: an https url or a local file" ;;
    *) [ -f "$bundle" ] || die "--bundle: no file $bundle"; cp "$bundle" "$work/bundle.tar.gz" ;;
  esac
  got=$(sha256sum "$work/bundle.tar.gz" | cut -d' ' -f1)
  if [ -n "$want_sha" ] && [ "$got" != "$want_sha" ]; then die "the bundle's SHA-256 is $got, not $want_sha: refused. The download is damaged or is another version: copy the whole line again from where you got it"; fi
  mkdir "$work/x"
  tar -xzf "$work/bundle.tar.gz" -C "$work/x" --no-same-owner
  [ -f "$work/x/VERSION" ] && [ -x "$work/x/bin/bos-server" ] && [ -f "$work/x/ui/index.html" ] || die "the bundle has no VERSION, bin/bos-server or ui/index.html"
  version=$(head -n 1 "$work/x/VERSION" | tr -cd 'A-Za-z0-9._+-')
  [ -n "$version" ] || die "the bundle's VERSION is empty"
  "$work/x/bin/bos-server" --help >/dev/null 2>&1 || die "bin/bos-server does not run on this system (glibc too old? Debian 12+ or Ubuntu 24.04+)"
  if [ -f "$work/x/PLATFORM" ] && [ "$(head -n 1 "$work/x/PLATFORM")" != linux-x86_64-server ]; then die "the bundle is for $(head -n 1 "$work/x/PLATFORM" | tr -cd 'A-Za-z0-9._-'), not for this server"; fi
  # An update a paired computer started must not run at the same time.
  if systemctl is-active --quiet bos-update.service 2>/dev/null; then die "an update is being applied now (systemctl status bos-update): try again when it is done"; fi
  # SERVER-READY-1: the line from the first install, pasted again after an update, must not put an older program on newer data (it
  # refuses to start on it). 1.2.0-dev.1 comes before 1.2.0: dpkg's '~'.
  newer() { dpkg --compare-versions "$(printf '%s' "$1" | sed 's/-/~/')" gt "$(printf '%s' "$2" | sed 's/-/~/')" 2>/dev/null; }
  have=$(head -n 1 "$PREFIX/current/VERSION" 2>/dev/null | tr -cd 'A-Za-z0-9._+-' || true)
  data=$(as_bos cat -- "$HOME_DIR/state/home-version" 2>/dev/null | head -n 1 | tr -cd 'A-Za-z0-9._+-' || true)
  keep=0
  if [ -n "$have" ] && newer "$have" "$version" && ! { [ -n "$data" ] && newer "$data" "$have"; }; then
    say "BattalionOS $have is installed, newer than this package ($version): kept $have"
    keep=1
  elif [ -n "$data" ] && newer "$data" "$version"; then
    die "the data on this server was last used by BattalionOS $data, and this package is the older $version, which cannot open it. Nothing was changed. Use the package of $data or newer"
  fi
  if [ "$keep" = 0 ]; then
    stage="putting BattalionOS $version in place"
    mkdir -p "$work/x/bundled"
    rm -rf "$PREFIX/$version.new"
    mkdir -p "$PREFIX"
    cp -a "$work/x" "$PREFIX/$version.new"
    chown -R root:root "$PREFIX/$version.new"
    chmod -R go-w "$PREFIX/$version.new"
    rm -rf "${PREFIX:?}/${version:?}"
    mv "$PREFIX/$version.new" "$PREFIX/$version"
    ln -sfn "$version" "$PREFIX/current.new" && mv -T "$PREFIX/current.new" "$PREFIX/current"
    say "installed BattalionOS $version (bundle sha256 $got) in $PREFIX/$version"
  fi
fi

# ---- 4. the owner's account -----------------------------------------------------------------------------------------------
stage="making the owner's account"
pwfile="$ETC/owner-password"
if [ ! -s "$pwfile" ]; then
  umask 077
  # 24 random bytes as URL-safe text: no quoting trouble anywhere it is typed.
  head -c 24 /dev/urandom | base64 | tr '+/' '-_' | tr -d '=\n' > "$pwfile"
  printf '\n' >> "$pwfile"
  umask 022
  say "made the owner's password in $pwfile (read it with: sudo cat $pwfile)"
fi
chown "$USER_NAME:$USER_NAME" "$pwfile"
chmod 0600 "$pwfile"
envfile="$ETC/bos.env"
if [ ! -f "$envfile" ]; then
  printf '# SERVER-SETUP-1: read by the bos-server service. BOS_OWNER_USER applies only while the owner has no password yet.\nBOS_OWNER_USER=%s\n' "$owner" > "$envfile"
fi
# --public-url is kept (a later run without it keeps the last one).
if [ -n "$public_url" ]; then
  grep -v '^BOS_PUBLIC_URL=' "$envfile" > "$envfile.new" || true
  printf 'BOS_PUBLIC_URL=%s\n' "$public_url" >> "$envfile.new"
  mv "$envfile.new" "$envfile"
fi
# SERVER-SETUP-2: --domain (and --email, a test CA) are kept too: a later run without them keeps the last ones.
setenvkey() { grep -v "^$1=" "$envfile" > "$envfile.new" || true; printf '%s=%s\n' "$1" "$2" >> "$envfile.new"; mv "$envfile.new" "$envfile"; }
if [ "$docker" = 0 ]; then setenvkey BOS_NO_DOCKER 1
elif grep -q '^BOS_NO_DOCKER=' "$envfile"; then grep -v '^BOS_NO_DOCKER=' "$envfile" > "$envfile.new" || true; mv "$envfile.new" "$envfile"; fi
[ -z "$domain" ] || setenvkey BOS_FRONT_DOMAIN "$domain"
[ -z "$email" ] || setenvkey BOS_FRONT_EMAIL "$email"
[ -z "$acme_ca" ] || setenvkey BOS_FRONT_ACME_CA "$acme_ca"
[ -z "$acme_ca_root" ] || setenvkey BOS_FRONT_ACME_CA_ROOT "$acme_ca_root"
domain=$(getkey BOS_FRONT_DOMAIN)
email=$(getkey BOS_FRONT_EMAIL)
acme_ca=$(getkey BOS_FRONT_ACME_CA)
acme_ca_root=$(getkey BOS_FRONT_ACME_CA_ROOT)
if [ -n "$domain" ]; then
  # The front (a container) reaches the OS on Docker's bridge address: reachable from this host and its containers only, never
  # from the network. An explicit --listen wins (then its host must be reachable from a container).
  bridge=$(docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}' 2>/dev/null || true)
  [ -n "$bridge" ] || bridge=172.17.0.1
  [ "$listen_set" = 1 ] || listen="$bridge:${listen##*:}"
  setenvkey BOS_PUBLIC_URL "https://$domain"
fi
chown root:"$USER_NAME" "$envfile"
chmod 0640 "$envfile"
# RELEASE-CHECK-0.2.22: the gateway answers only to loopback names and os.json web.allowedHosts (a DNS-rebinding guard), and a
# page may sign in only from web.publicOrigins. With --domain the front forwards Host: <domain> and this script's own health
# check and pairing call use the bridge address, so both are allowed here; without it every request is refused 403 "does not answer to".
if [ -n "$domain" ]; then
  osj="$HOME_DIR/os.json"
  webblock=$(printf '"web":{"allowedHosts":["%s","%s"],"publicOrigins":["https://%s","http://%s"]}' "$domain" "${listen%:*}" "$domain" "$listen")
  if as_bos test -e "$osj" && ! as_bos test -r "$osj"; then die "$osj cannot be read by $USER_NAME: sudo chown -h $USER_NAME:$USER_NAME $osj, then run this again"; fi
  osnow=$(as_bos cat -- "$osj" 2>/dev/null || true)
  if ! printf '%s' "$osnow" | grep -q '[^[:space:]{}]'; then
    printf '{%s}\n' "$webblock" | home_write "$osj"
  elif ! printf '%s' "$osnow" | grep -q '"web"'; then
    printf '%s\n' "$osnow" | sed "0,/{/s|{|{$webblock,|" | home_write "$osj"
  elif ! printf '%s' "$osnow" | grep -q '"allowedHosts"'; then
    say "warning: $osj has a \"web\" section without allowedHosts: add \"$domain\" and \"${listen%:*}\" to web.allowedHosts yourself"
  elif ! printf '%s' "$osnow" | grep -Fq "\"$domain\""; then
    # Another --domain than last time: added beside what is there.
    printf '%s\n' "$osnow" | sed "s|\"allowedHosts\"[[:space:]]*:[[:space:]]*\[|&\"$domain\",|; s|\"publicOrigins\"[[:space:]]*:[[:space:]]*\[|&\"https://$domain\",|" | home_write "$osj"
  fi
fi
owner=$(sed -n 's/^BOS_OWNER_USER=//p' "$envfile" | head -n 1)
public_url=$(sed -n 's/^BOS_PUBLIC_URL=//p' "$envfile" | head -n 1)

# ---- 5. the service -------------------------------------------------------------------------------------------------------
stage="starting the bos-server service"
port=${listen##*:}
host=${listen%:*}
case "$host" in 0.0.0.0|'[::]'|'') local_base="http://127.0.0.1:$port" ;; *) local_base="http://$host:$port" ;; esac
# PEER-UPDATE-1: the apply step, when this bos-server has one. It runs as root because the program is root's; the server (user bos)
# only leaves a package and a request in its staging folder. The path unit starts it when the request is there, and it runs once at
# boot to undo an update a power loss cut short.
updates=0
if "$PREFIX/current/bin/bos-server" --help 2>/dev/null | grep -q update-apply; then
  updates=1
  install -d -m 0755 -o root -g root "$PREFIX/update"
  cat > "$UPD_SERVICE.new" <<EOF
# PEER-UPDATE-1: written by packaging/server/install.sh (run it again to change it).
[Unit]
Description=Apply a signed BattalionOS update sent by a paired computer

[Service]
Type=oneshot
ExecStart=$PREFIX/current/bin/bos-server update-apply --home $HOME_DIR --prefix $PREFIX --health $local_base/v1/health --service bos-server
TimeoutStartSec=30min

[Install]
WantedBy=multi-user.target
EOF
  mv "$UPD_SERVICE.new" "$UPD_SERVICE"
  cat > "$UPD_PATH.new" <<EOF
# PEER-UPDATE-1: written by packaging/server/install.sh (run it again to change it).
[Unit]
Description=Watch for a BattalionOS update sent by a paired computer

[Path]
PathExists=$HOME_DIR/staging/peer-update/request.json
Unit=bos-update.service

[Install]
WantedBy=multi-user.target
EOF
  mv "$UPD_PATH.new" "$UPD_PATH"
fi
cat > "$UNIT.new" <<EOF
# SERVER-SETUP-1: written by packaging/server/install.sh (run it again to change it).
[Unit]
Description=BattalionOS server (bos-server)
Wants=network-online.target
After=network-online.target docker.service

[Service]
User=$USER_NAME
Group=$USER_NAME
Environment=BATTALION_HOME=$HOME_DIR
Environment=BOS_OWNER_PASSWORD_FILE=$pwfile
# The name a paired computer shows (the OS reads HOSTNAME; a service has none unless given): the server's host name.
Environment=HOSTNAME=%H
$([ "$updates" = 0 ] || printf 'Environment=BOS_UPDATE_DIR=%s\n' "$PREFIX/update")
$([ -z "$domain" ] || printf '# SEC-FRONT-ADDRESS: whose word on a visitor'"'"'s address counts (bos-front-address.service keeps it).\nEnvironment=BOS_TRUSTED_PROXIES_FILE=%s\n' "$FRONT_ADDRESS")
EnvironmentFile=$envfile
ExecStart=$PREFIX/current/bin/bos-server --listen $listen --web-root $PREFIX/current/ui --bundled $PREFIX/current/bundled
Restart=on-failure
RestartSec=3
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=full
ProtectHome=true
ReadWritePaths=$HOME_DIR

[Install]
WantedBy=multi-user.target
EOF
mv "$UNIT.new" "$UNIT"
systemctl daemon-reload
systemctl enable bos-server >/dev/null 2>&1
systemctl restart bos-server

i=0
until curl -fsS "$local_base/v1/health" >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -le 60 ] || { journalctl -u bos-server -n 8 --no-pager -o cat >&2 || true; die "BattalionOS was installed but does not start: its last words are above (all of them: journalctl -u bos-server)"; }
  sleep 1
done
say "bos-server runs (systemctl status bos-server; journalctl -u bos-server)"
if [ "$updates" = 1 ]; then
  systemctl enable bos-update.service >/dev/null 2>&1
  systemctl enable --now bos-update.path >/dev/null 2>&1 || die "the update watcher does not start (journalctl -u bos-update.path)"
  say "a paired computer can send this server signed updates (off: Settings > Paired computers > Can update this computer; log: journalctl -u bos-update)"
fi

# ---- 5b. the OS's own https address (--domain) ---------------------------------------------------------------------------
# A front holds 80/443 for the domain until Services installs its edge (Set up for sites): Services reads front.json, serves
# the same address from the edge and takes the ports over. Once the edge holds them this step leaves them alone.
if [ -n "$domain" ]; then
  upstream="${listen%:*}:${listen##*:}"
  stage="setting up https://$domain"
  edge_name=$(docker ps --filter publish=443 --format '{{.Names}}' 2>/dev/null | grep -E '^bos-[0-9a-f]{8}-' | head -n 1 || true)
  if [ -n "$edge_name" ]; then
    say "ports 80/443 are held by $edge_name (the Services edge): it serves https://$domain; the front is not started"
  else
    install -d -m 0755 "$ETC/front"
    {
      printf '# SERVER-SETUP-2: written by install.sh (run it again to change it). https://%s -> the OS at %s.\n{\n' "$domain" "$upstream"
      [ -z "$email" ] || printf '\temail %s\n' "$email"
      [ -z "$acme_ca" ] || printf '\tacme_ca %s\n' "$acme_ca"
      [ -z "$acme_ca_root" ] || printf '\tacme_ca_root /etc/caddy/acme-root.pem\n'
      printf '}\n\n%s {\n\treverse_proxy %s\n}\n' "$domain" "$upstream"
    } > "$ETC/front/Caddyfile"
    [ -z "$acme_ca_root" ] || cp "$acme_ca_root" "$ETC/front/acme-root.pem"
    # Downloaded first, on its own: a full disk or no connection is then not mistaken for a busy port.
    if ! docker image inspect caddy:2-alpine >/dev/null 2>&1; then
      docker pull -q caddy:2-alpine > "$work/pull.log" 2>&1 || { tail -n 3 "$work/pull.log" | cut -c1-300 >&2; die "the web server for https://$domain (the image caddy:2-alpine) cannot be downloaded: the reason is above. Is the disk full ($(free_mb /var/lib/containerd) MB free)? Fix it, $again"; }
    fi
    docker rm -f bos-front >/dev/null 2>&1 || true
    root_mount=
    [ -z "$acme_ca_root" ] || root_mount="-v $ETC/front/acme-root.pem:/etc/caddy/acme-root.pem:ro"
    # shellcheck disable=SC2086
    docker run -d --name bos-front --restart unless-stopped --label bos.front=true -p 80:80 -p 443:443 \
      -v bos-front-data:/data -v bos-front-config:/config -v "$ETC/front/Caddyfile:/etc/caddy/Caddyfile:ro" $root_mount \
      caddy:2-alpine >/dev/null 2> "$work/run.log" || { tail -n 3 "$work/run.log" | cut -c1-300 >&2; die "the web server for https://$domain (container bos-front) does not start: the reason is above"; }
  fi
  # SEC-FRONT-ADDRESS: every visitor reaches the OS through that container, so the OS must know its address to tell visitors apart
  # (else one stranger's failed sign-ins lock out everybody). Docker gives it another one when it is started again, and the sites' edge
  # takes over while the OS runs: a service follows it. Only that container's own addresses: any other container that could name a
  # visitor's address would get round the sign-in limit. In /run, so nothing old is believed after a restart.
  stage="following the address of the web server for https://$domain"
  install -d -m 0755 "$ETC/front"
  cat > "$ETC/front/address.sh.new" <<'EOF'
#!/bin/sh
# SEC-FRONT-ADDRESS: written by install.sh (run it again to change it); run by bos-front-address.service.
# Keeps in $1 the addresses of the container that serves this server's https address: bos-front, or the sites' edge of Services.
set -eu
out=$1
write() {
  : > "$out.new"
  docker ps --no-trunc --filter publish=443 --format '{{.ID}} {{.Names}}' > "$out.ps"
  while read -r id name; do
    printf '%s\n' "$name" | grep -Eq '^bos-(front$|[0-9a-f]{8}-)' || continue
    # Gone since: the event of that comes next.
    docker inspect -f '{{range .NetworkSettings.Networks}}{{println .IPAddress}}{{end}}' "$id" 2>/dev/null | grep -E '^[0-9]+(\.[0-9]+){3}$' >> "$out.new" || true
  done < "$out.ps"
  mv "$out.new" "$out"
}
since=$(date +%s)
write
docker events --since "$since" --filter event=start --filter event=die --filter event=connect --filter event=disconnect --format '{{.Action}}' |
  while read -r _; do write; done
# Docker stopped: systemd starts this again, and until then nobody is believed.
exit 1
EOF
  chmod 0755 "$ETC/front/address.sh.new"
  mv "$ETC/front/address.sh.new" "$ETC/front/address.sh"
  cat > "$FRONT_UNIT.new" <<EOF
# SEC-FRONT-ADDRESS: written by packaging/server/install.sh (run it again to change it).
[Unit]
Description=Tell BattalionOS the address of the web server in front of it
After=docker.service
StartLimitIntervalSec=0

[Service]
ExecStart=$ETC/front/address.sh $FRONT_ADDRESS
RuntimeDirectory=bos-front
RuntimeDirectoryMode=0755
UMask=0022
Restart=always
RestartSec=2
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true

[Install]
WantedBy=multi-user.target
EOF
  mv "$FRONT_UNIT.new" "$FRONT_UNIT"
  systemctl daemon-reload
  systemctl enable bos-front-address >/dev/null 2>&1
  systemctl restart bos-front-address
  i=0
  until [ -s "$FRONT_ADDRESS" ]; do
    i=$((i + 1))
    [ "$i" -le 30 ] || { journalctl -u bos-front-address -n 5 --no-pager -o cat >&2 || true; die "the address of the web server for https://$domain is not found, so a stranger's failed sign-ins would lock you out too: its last words are above (journalctl -u bos-front-address)"; }
    sleep 1
  done
  "$PREFIX/current/bin/bos-server" --help 2>/dev/null | grep -q BOS_TRUSTED_PROXIES_FILE ||
    say "warning: this BattalionOS is too old to tell visitors apart behind https://$domain: a stranger's failed sign-ins can lock you out for a while. Run this again with a newer --bundle"
  stage="setting up https://$domain"
  printf '{"domain":"%s","upstream":"%s","container":"bos-front"}\n' "$domain" "$upstream" | home_write "$HOME_DIR/front.json"
  # SERVER-READY-1: "installed" means the address answers. -k: whether a browser trusts the certificate is the authority's doing (a test
  # one here); until there is one, the connection itself fails.
  say "waiting for the certificate of $domain (up to $cert_wait s)"
  i=0
  until curl -fsSk -m 5 --resolve "$domain:443:127.0.0.1" "https://$domain/v1/health" >/dev/null 2>&1; do
    i=$((i + 2))
    if [ "$i" -gt "$cert_wait" ]; then
      why=$(docker logs --tail 80 "${edge_name:-bos-front}" 2>&1 | grep '"level":"error"' | sed -n 's/.*"error":"\(\([^"\\]\|\\.\)*\)".*/\1/p' | sed 's/\\"/"/g' | tail -n 1 | cut -c1-300 || true)
      die "BattalionOS runs, but https://$domain does not answer yet: there is no certificate.${why:+ The certificate authority said: $why.} Most often ports 80 and 443 are closed in the firewall of the company you rent this server from: open both, $again. It goes on trying by itself too"
    fi
    sleep 2
  done
  say "https://$domain answers"
fi

# ---- 6. where to go next --------------------------------------------------------------------------------------------------
stage="making the pairing link"
open=${public_url:-$local_base}
tunnel=0
case "$open" in http://127.0.0.1:*|http://localhost:*) tunnel=1 ;; esac
echo
echo "BattalionOS is running on this server."
echo
echo "  Sign in:   $open/"
echo "             Person: $owner    Password: shown by   cat $pwfile"
if [ "$tunnel" = 1 ]; then
  echo "             This server answers only itself. On your computer, in a second window that stays open:"
  echo "               ssh -L $port:127.0.0.1:$port root@${my_ip:-<this server>}"
  echo "             The address above, and pairing, work only while that window is open. For an address that always works,"
  echo "             run this again with --domain os.<your domain>."
fi
if [ "$pair" = 1 ]; then
  pair_url=
  case "$open" in https://*|http://127.0.0.1:*|http://localhost:*) pair_url=$open ;; esac
  if [ -z "$pair_url" ]; then
    echo "  Pairing: a paired computer needs this server at https:// (or http:// on loopback). Put HTTPS in front, then run this again with --public-url."
  else
    jar="$(mktemp)"
    body=$(printf '{"user":"%s","password":"%s"}' "$owner" "$(head -n 1 "$pwfile")")
    login=$(printf '%s' "$body" | curl -fsS -D "$jar" -H 'content-type: application/json' -H "origin: $local_base" --data-binary @- "$local_base/v1/login" 2>/dev/null || true)
    body=
    csrf=$(printf '%s' "$login" | sed -n 's/.*"csrf":"\([^"]*\)".*/\1/p')
    code=
    answer=
    # The session cookie is Secure on a non-loopback host (the bridge address): curl neither keeps nor sends it over http, so read it from the response headers and send it by hand.
    cookie=$(sed -n 's/^[Ss]et-[Cc]ookie: \([^;]*\).*/\1/p' "$jar" | tr -d '\r' | paste -sd';' -)
    if [ -n "$csrf" ]; then
      answer=$(printf '{"cmd":"os_peer_pair_start","args":{"url":"%s"}}' "$pair_url" | curl -sS -H "cookie: $cookie" -H 'content-type: application/json' \
        -H "origin: $local_base" -H "x-bos-csrf: $csrf" --data-binary @- "$local_base/v1/call" 2>/dev/null || true)
      link=$(printf '%s' "$answer" | sed -n 's/.*"link":"\([^"]*\)".*/\1/p')
      code=$(printf '%s' "$answer" | sed -n 's/.*"code":"\([A-Z0-9-]*\)".*/\1/p')
      curl -fsS -H "cookie: $cookie" -H "origin: $local_base" -H "x-bos-csrf: $csrf" -X POST "$local_base/v1/logout" >/dev/null 2>&1 || true
    fi
    rm -f "$jar"
    if [ -n "$code" ]; then
      echo
      echo "  Pair it with your desktop (the link works for 10 minutes, once; run this line again for a new one):"
      echo "    1. In BattalionOS on your computer: Settings > Paired computers > Add a computer."
      echo "    2. Paste this, then Next, then Pair:"
      echo "         $link"
      echo "    3. On the server's row: Set up for sites > Set up."
    else
      echo "  Pairing: no code could be made now. Sign in, then Settings > Paired computers > Pair a computer. ($(printf '%s' "$answer$login" | head -c 200))"
    fi
  fi
fi
}
main "$@"
