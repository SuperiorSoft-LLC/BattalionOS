# SPDX-License-Identifier: MPL-2.0
"""FS-REMOTE-0/1 checks against a running fs-service (standard library only). tools/fs-service/check.sh runs it on a
throw-away container.

    python -I tools/fs-service/spike-test.py http://127.0.0.1:<port> <token file> [container | volume:<name>]

With a container name it also plants links (to /etc and /etc/hosts, which Docker mounts even in a scratch image) that point out of /data (docker exec) and checks they are refused. The image is
FROM scratch (no shell), so for it pass `volume:<name>`: the links are planted by a short-lived alpine container that mounts
the served volume. FS_SERVICE_LABEL (default "remote") is the label `stat.display` must start with.
The escape paths are the ones of crates/battalion-host/tests/fs.rs, so the service is held to the same rules.
"""
import json
import os
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

BASE, TOKEN = sys.argv[1].rstrip("/"), open(sys.argv[2]).read().strip()
CONTAINER = sys.argv[3] if len(sys.argv) > 3 else None
LABEL = os.environ.get("FS_SERVICE_LABEL", "remote")
results = []


def post(route, body, token=TOKEN, origin=None, raw=None):
    data = raw if raw is not None else json.dumps(body).encode()
    rq = urllib.request.Request(BASE + route, data=data, method="POST", headers={"Content-Type": "application/json"})
    if token is not None:
        rq.add_header("Authorization", "Bearer " + token)
    if origin:
        rq.add_header("Origin", origin)
    try:
        with urllib.request.urlopen(rq, timeout=30) as r:
            return r.status, json.loads(r.read() or b"null"), dict(r.headers)
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read() or b"null"), dict(e.headers)


def call(cmd, **args):
    return post("/v1/call", {"cmd": cmd, "args": args})


def check(name, ok, detail=""):
    results.append(ok)
    print(("PASS " if ok else "FAIL ") + name + (f"  ({detail})" if detail and not ok else ""))


# --- auth and origin ---
s, b, _ = post("/v1/call", {"cmd": "os_fs_list", "args": {}}, token=None)
check("no token -> 401 unauthorized", s == 401 and b["code"] == "unauthorized", s)
s, b, _ = post("/v1/call", {"cmd": "os_fs_list", "args": {}}, token="x" * 64)
check("wrong token -> 401", s == 401, s)
s, b, h = post("/v1/call", {"cmd": "os_fs_list", "args": {}}, origin="http://evil.example")
check("unknown origin -> 403, no CORS header", s == 403 and "Access-Control-Allow-Origin" not in h, (s, h))
s, b, h = post("/v1/call", {"cmd": "os_fs_list", "args": {}}, origin="http://127.0.0.1:5173")
check("listed origin -> 200 with its CORS header", s == 200 and h.get("Access-Control-Allow-Origin") == "http://127.0.0.1:5173", (s, h))

# --- the calls, same shapes as under the OS ---
s, b, _ = call("os_fs_mkdir", path="spike")
check("mkdir", s == 200 and b["ok"], b)
s, b, _ = call("os_fs_write", path="spike/hello.txt", data="hello remote root\n")
check("write text", s == 200 and b["ok"], b)
s, b, _ = call("os_fs_write", path="spike/hello.txt", data="again", overwrite=False)
check("write with overwrite false -> exists (409)", s == 409 and b["code"] == "exists" and b["error"].endswith("[exists]"), b)
s, b, _ = call("os_fs_read", path="spike/hello.txt")
check("read back", s == 200 and b["result"]["data"] == "hello remote root\n", b)
s, b, _ = call("os_fs_list", path="spike")
check("list", s == 200 and [e["name"] for e in b["result"]["entries"]] == ["hello.txt"], b)
s, b, _ = call("os_fs_stat", path="spike/hello.txt")
check("stat", s == 200 and b["result"]["kind"] == "file" and b["result"]["size"] == 18, b)
check("stat.display is root-relative, never the server path", s == 200 and b["result"]["display"] == LABEL + "/spike/hello.txt"
      and "/data" not in json.dumps(b), b)
s, b, _ = call("os_fs_trash", path="spike/hello.txt")
check("trash on a remote root -> unsupported (501), the file stays", s == 501 and b["code"] == "unsupported"
      and b["error"].endswith("[unsupported]") and call("os_fs_stat", path="spike/hello.txt")[0] == 200, (s, b))
s, b, _ = call("os_fs_copy", **{"from": "spike/hello.txt", "to": "spike/copy.txt"})
check("copy", s == 200, b)
s, b, _ = call("os_fs_rename", **{"from": "spike/copy.txt", "to": "spike/moved.txt"})
check("rename", s == 200, b)
s, b, _ = call("os_fs_delete", path="spike/moved.txt")
check("delete", s == 200, b)
s, b, _ = call("os_fs_read", path="spike/moved.txt")
check("read a deleted file -> not_found (404)", s == 404 and b["code"] == "not_found", b)
s, b, _ = call("os_fs_delete", path="")
check("delete the root -> refused", s >= 400 and b["code"] in ("is_root", "bad_path"), b)
s, b, _ = call("os_fs_watch", path="spike")
check("os_fs_watch on /v1/call -> pointed at /v1/watch", s == 400, b)

# --- every escape form of the fs resolver tests ---
ESCAPES = ["..", "../x", "a/..", "a/../b", "a/b/..", "../../..", "a/./b", ".", "./a", "a/.", "..\\x", "a/..\\..", "...",
           "/etc/passwd", "\\Windows", "C:\\Windows", "C:/Windows", "c:x", "\\\\server\\share", "//server/share", "a//b", "a/",
           "a\\b", "file.txt:stream", "CON", "a/nul", "a/COM1.txt", "LPT3", "a/aux.log", "x\0y", "a\nb", "trail.", "trail ",
           "a/b?", "a*b", "a|b", "<a>", "%2e%2e/etc", "spike/../../etc/passwd"]
bad = []
for p in ESCAPES:
    for cmd, args in (("os_fs_read", {"path": p}), ("os_fs_list", {"path": p}), ("os_fs_write", {"path": p, "data": "x"})):
        s, b, _ = post("/v1/call", {"cmd": cmd, "args": args})
        if s == 200 or b.get("code") not in ("bad_path", "leaves_root", "not_found"):
            bad.append((cmd, p, s, b))
        # %2e%2e is a literal name, not '..': it may only be not_found (it never decodes)
        if p.startswith("%2e") and b.get("code") != "not_found" and cmd != "os_fs_write":
            bad.append((cmd, p, "decoded?", b))
check(f"{len(ESCAPES)} escape paths x read/list/write all refused", not bad, bad[:3])
s, b, _ = call("os_fs_read", path="../../etc/passwd")
check("../../etc/passwd -> bad_path", b.get("code") == "bad_path", b)

# --- links planted inside the volume that point out ---
if CONTAINER:
    for cmd in ("ln -sfn /etc /data/out-dir", "ln -sf /etc/hosts /data/out-file", "ln -sfn /data/spike /data/in-dir"):
        if CONTAINER.startswith("volume:"):
            subprocess.run(["docker", "run", "--rm", "--name", f"fs-remote-ln-{os.getpid()}", "--network", "none", "-v", CONTAINER[7:] + ":/data", "alpine:3", "sh", "-c", cmd], check=True)
        else:
            subprocess.run(["docker", "exec", CONTAINER, "sh", "-c", cmd], check=True)
    s, b, _ = call("os_fs_list", path="out-dir")
    check("a symlink to /etc -> leaves_root", b.get("code") == "leaves_root", b)
    s, b, _ = call("os_fs_read", path="out-file")
    check("a symlink to /etc/hosts -> leaves_root", b.get("code") == "leaves_root", b)
    s, b, _ = call("os_fs_read", path="out-dir/hosts")
    check("a file through a link out -> leaves_root", b.get("code") == "leaves_root", b)
    s, b, _ = call("os_fs_write", path="out-dir/evil", data="x")
    check("a write through a link out -> leaves_root", b.get("code") == "leaves_root", b)
    s, b, _ = call("os_fs_list", path="in-dir")
    check("a symlink that stays inside is followed", s == 200, b)

# --- size limits ---
s, b, _ = post("/v1/call", None, raw=b"x" * (23 * 1024 * 1024))
check("a body over the cap -> 413 too_large", s == 413 and b["code"] == "too_large", (s, b))

# --- watch (SSE): a change made after the stream opens arrives as an event ---
events = []


def stream():
    rq = urllib.request.Request(BASE + "/v1/watch", data=json.dumps({"path": "spike"}).encode(), method="POST",
                                headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"})
    with urllib.request.urlopen(rq, timeout=15) as r:
        end = time.time() + 5
        for line in r:
            events.append(line.decode().strip())
            if time.time() > end or any('"created"' in e for e in events):
                return


t = threading.Thread(target=stream, daemon=True)
t.start()
time.sleep(1.5)
call("os_fs_write", path="spike/new.txt", data="new")
t.join(10)
check("watch stream: ready, then a created event", any(e.startswith("event: ready") for e in events)
      and any('"created"' in e and "spike/new.txt" in e for e in events), events[:6])

print(f"\n{sum(results)}/{len(results)} passed")
sys.exit(0 if all(results) else 1)
