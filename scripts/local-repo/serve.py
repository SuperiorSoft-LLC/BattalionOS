# SPDX-License-Identifier: MPL-2.0
"""BOS-LOCALREPO-1: the local repo's static server. Loopback only (127.0.0.1), read only, no directory listing.

Serves from <root> ONLY: /os/... (the OS feed and its MSIs), /apps/... (app feeds and packages), /catalog.json and
/catalog.json.minisig. Everything else (keys/, work/, instances/) answers 404, so the local test key never leaves the disk.
Usage: python -I serve.py <root> <port>
"""
import functools
import http.server
import sys
from urllib.parse import unquote

FILES = ("/catalog.json", "/catalog.json.minisig")
PREFIXES = ("/os/", "/apps/")


def allowed(raw_path: str) -> bool:
    p = unquote(raw_path.split("?", 1)[0].split("#", 1)[0])
    if "\\" in p or "\0" in p or any(part in ("..", ".") for part in p.split("/")):
        return False
    return p in FILES or (p.startswith(PREFIXES) and not p.endswith("/"))


class Handler(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if not allowed(self.path):
            self.send_error(404)
            return
        super().do_GET()

    def do_HEAD(self):
        if not allowed(self.path):
            self.send_error(404)
            return
        super().do_HEAD()

    def list_directory(self, path):
        self.send_error(404)
        return None

    def end_headers(self):
        # A published feed must be read fresh by the next check.
        self.send_header("Cache-Control", "no-store")
        super().end_headers()


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit("usage: serve.py <root> <port>")
    root, port = sys.argv[1], int(sys.argv[2])
    handler = functools.partial(Handler, directory=root)
    with http.server.ThreadingHTTPServer(("127.0.0.1", port), handler) as s:
        print(f"local repo: serving {root} on http://127.0.0.1:{port}/ (os/, apps/, catalog.json only)", flush=True)
        s.serve_forever()


if __name__ == "__main__":
    main()
