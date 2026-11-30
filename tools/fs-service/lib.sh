# SPDX-License-Identifier: MPL-2.0
# REF-SH-1: the blocks check.sh and try-browser.sh share. Source it: . "$here/lib.sh"

# fs_python <caller>: set $py to a python 3 that really runs (skips a store stub that only prints); exits 2 without one.
fs_python() {
  py=""
  for c in python3 python; do "$c" -I -c pass >/dev/null 2>&1 && { py="$c"; break; }; done
  [ -n "$py" ] || { echo "$1: python 3 is needed" >&2; exit 2; }
}

# fs_free_port: print a free high port, asked of the OS on loopback.
fs_free_port() {
  "$py" -I -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()'
}

# fs_make_token <file>: write a fresh random token into <file> (never on a command line or in a log).
fs_make_token() {
  "$py" -I -c 'import secrets,sys; open(sys.argv[1], "w").write(secrets.token_hex(32))' "$1"
}

# fs_wait_port <port> <caller>: wait up to 10 s for 127.0.0.1:<port> to accept; exits non-zero on a timeout.
fs_wait_port() {
  for _ in $(seq 1 50); do
    "$py" -I -c 'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 1).close()' "$1" 2>/dev/null && return 0
    sleep 0.2
  done
  echo "$2: nothing answered on 127.0.0.1:$1 after 10 s" >&2
  exit 1
}
