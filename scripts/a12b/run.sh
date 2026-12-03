#!/usr/bin/env bash
# CM-A12b: Small-tier memory run with the real Starbase image. Needs the image loaded as local-test/starbase:c6b.
# Containers: bos-test-a12b-{caddy,postgres,starbase,manager,load}; network bos-test-a12b-net. Usage: [STARBASE_MEM=384m] run.sh [seconds] [workers]; set KEEP=1 to leave the containers up.
set -u; D=$(cd "$(dirname "$0")" && pwd); SECS=${1:-60}; W=${2:-15}; N=bos-test-a12b; MSYS_NO_PATHCONV=1; export MSYS_NO_PATHCONV
# Docker Desktop cannot bind-mount a file from a path with spaces: stage the inputs in a space-free temp dir.
S=${TMPDIR:-${TEMP:-/tmp}}/a12b-stage; rm -rf "$S"; mkdir -p "$S"; cp -r "$D/config" "$D/Caddyfile" "$D/manager.js" "$D/load.js" "$S/"
W_(){ cygpath -w "$1" 2>/dev/null || echo "$1"; }
docker network create $N-net >/dev/null
lim(){ echo --memory $1 --memory-swap $1; }
docker run -d --name $N-postgres --network $N-net $(lim 256m) -e POSTGRES_PASSWORD=pw -e POSTGRES_DB=starbase postgres:16-alpine -c shared_buffers=64MB -c max_connections=20 -c work_mem=2MB -c maintenance_work_mem=32MB >/dev/null
until docker exec $N-postgres pg_isready -U postgres -d starbase >/dev/null 2>&1; do sleep 1; done; sleep 2
docker run -d --name $N-starbase --network $N-net $(lim ${STARBASE_MEM:-384m}) -v "$(W_ $S/config)":/config:ro -e DATABASE_URL=postgres://postgres:pw@$N-postgres:5432/starbase -e SUPERIORSOFT_DATABASE_POOL=5 local-test/starbase:c6b >/dev/null
docker run -d --name $N-caddy --network $N-net $(lim 64m) -v "$(W_ $S/Caddyfile)":/etc/caddy/Caddyfile:ro caddy:2-alpine >/dev/null
docker run -d --name $N-manager --network $N-net $(lim 96m) -v "$(W_ $S/manager.js)":/m.js:ro node:22-slim node /m.js >/dev/null
sleep 6
for c in caddy postgres starbase manager; do echo "idle $c $(docker stats --no-stream --format '{{.MemUsage}}' $N-$c)"; done
docker run -d --name $N-load --network $N-net $(lim 128m) -v "$(W_ $S/load.js)":/l.js:ro node:22-slim node /l.js $SECS $W >/dev/null
: > "$D/stats.csv"
while [ "$(docker inspect -f '{{.State.Running}}' $N-load)" = true ]; do
  docker stats --no-stream --format '{{.Name}},{{.MemUsage}}' $N-caddy $N-postgres $N-starbase $N-manager | sed "s/^/$(date +%s),/" >> "$D/stats.csv"; done
echo "load: $(docker logs $N-load 2>&1 | tail -1)"
# cgroup memory.peak read from the host cgroup tree (the starbase image has no shell or cat to exec).
for c in caddy postgres starbase manager; do
  ID=$(docker inspect -f '{{.Id}}' $N-$c)
  docker run --rm --privileged --cgroupns=host alpine sh -c "p=/sys/fs/cgroup/docker/$ID; echo cgroup $c peak_bytes=\$(cat \$p/memory.peak) file_bytes_at_end=\$(grep '^file ' \$p/memory.stat | cut -d' ' -f2) oom_kill=\$(grep oom_kill \$p/memory.events | cut -d' ' -f2)"
  echo "  $c OOMKilled=$(docker inspect -f '{{.State.OOMKilled}}' $N-$c) restarts=$(docker inspect -f '{{.RestartCount}}' $N-$c)"
done
# peak working set per container from the 1-per-cycle docker stats samples
python -I -c "
import csv,re,sys,collections
mx=collections.defaultdict(float)
for r in csv.reader(open(sys.argv[1])):
    if len(r)<3: continue
    m=re.match(r'([\d.]+)(MiB|GiB|KiB|B)',r[2].strip())
    mx[r[1]]=max(mx[r[1]],float(m.group(1))*{'MiB':1,'GiB':1024,'KiB':1/1024,'B':1/1048576}[m.group(2)])
for k,v in sorted(mx.items()): print('stats peak',k,round(v,1),'MiB')
" "$(cygpath -m "$D/stats.csv" 2>/dev/null || echo "$D/stats.csv")"
if [ "${KEEP:-0}" != 1 ]; then docker rm -f $N-load $N-caddy $N-manager $N-starbase $N-postgres >/dev/null; docker network rm $N-net >/dev/null; fi
