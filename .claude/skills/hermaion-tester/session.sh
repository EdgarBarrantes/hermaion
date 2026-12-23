#!/bin/sh
# One isolated try-out session: a container with NO network (only its own loopback), holding
# the practice lab and Hermaion. Nothing in it can reach the internet or the host, and nothing it
# writes lands on the host: its files live in the container and go when it is removed.
#
#   session.sh build                    build the image once (needs the network; a few minutes)
#   session.sh up   <name> [binary]     start a session; prints its settings
#   session.sh run  <name> <command...> run a command inside it (as an unprivileged user)
#   session.sh put  <name> <file>       copy a file of yours into /work/in/
#   session.sh get  <name> <path> <dir> copy a file or folder out (screenshots, logs)
#   session.sh down <name>              remove the session
#
# <name> is yours to choose, letters and digits (for example your agent's task plus a number).
# Inside every session the addresses are the same, since each has its own loopback:
#   Hermaion UI/API/MCP  http://127.0.0.1:9081      proxy  127.0.0.1:9080
#   lab                http://127.0.0.1:7080      https://127.0.0.1:7443
#   CA file            /work/ca.pem               repo (read only)  /repo
#   browser            chromium  (launch flags are in SKILL.md); a virtual screen is on :99,
#                      so Hermaion's own "launch browser" works too
set -eu
cmd=${1:?build, up, run, put, get or down}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
image=hermaion-try

if [ "$cmd" = build ]; then exec docker build -t "$image" "$here"; fi

name=${2:?session name}
case $name in *[!A-Za-z0-9]*) echo "session name: letters and digits only" >&2; exit 2;; esac
box=hermaion-try-$name

case $cmd in
up)
  bin=${3:-$repo/target/release/hermaion}
  [ -x "$bin" ] || { echo "no Hermaion binary at $bin" >&2; exit 1; }
  docker image inspect "$image" > /dev/null 2>&1 || { echo "run: $0 build" >&2; exit 1; }
  docker run -d --name "$box" --network none --init \
    --tmpfs /work:exec,uid=1000,gid=1000,size=2g --shm-size 1g \
    -v "$repo":/repo:ro -v "$bin":/usr/local/bin/hermaion:ro \
    "$image" sh -c '
      mkdir -p /work/in /work/out
      Xvfb :99 -screen 0 1440x900x24 -nolisten tcp > /dev/null 2>&1 &
      (cd /repo && node lab/server.mjs --http-port 7080 --https-port 7443 > /work/lab.json 2> /work/lab.err) &
      hermaion --data-dir /work/data --proxy-addr 127.0.0.1:9080 --app-addr 127.0.0.1:9081 > /work/hermaion.log 2>&1 &
      wait' > /dev/null
  n=0
  until docker exec "$box" sh -c 'curl -sf -H "X-Hermaion: 1" http://127.0.0.1:9081/api/status > /dev/null && [ -s /work/lab.json ]' 2> /dev/null; do
    n=$((n+1)); [ $n -gt 100 ] && { echo "did not start; see: $0 run $name cat /work/hermaion.log /work/lab.err" >&2; exit 1; }
    sleep 0.2
  done
  docker exec "$box" curl -s http://127.0.0.1:9081/api/ca.pem -o /work/ca.pem
  echo "session $name is up: UI http://127.0.0.1:9081  proxy 127.0.0.1:9080  lab http 7080 https 7443  CA /work/ca.pem"
  ;;
run)  shift 2; exec docker exec -i "$box" "$@" ;;
put)  f=${3:?file}; tar -C "$(dirname "$f")" -cf - "$(basename "$f")" | docker exec -i "$box" tar -xf - -C /work/in ;;
get)  # /work is memory-backed, so docker cp cannot see it: stream it out instead.
      src=${3:?path in the session}; mkdir -p "${4:?folder on the host}"
      docker exec "$box" tar -C "$(dirname "$src")" -cf - "$(basename "$src")" | tar -xf - -C "$4" ;;
down) docker rm -f "$box" > /dev/null 2>&1 || true ;;
*) echo "build, up, run, put, get or down" >&2; exit 2 ;;
esac
