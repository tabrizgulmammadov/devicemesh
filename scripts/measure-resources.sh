#!/bin/sh
# Resource use (docs/TESTING.md, "Resource use"): release binary sizes, idle memory and CPU of
# the agent and the bot, and the X11 helper's capture path on Xvfb.
#
# Linux, root (network namespaces and a private /etc/hosts), with openssl, python3, iproute2,
# strip and Xvfb. Run from anywhere in the repository:
#   sudo -E scripts/measure-resources.sh [SECONDS]      # default 60 per measure
# CARGO_TARGET_DIR is used when set.
#
# Each program runs in a network namespace of its own with only loopback, so nothing leaves the
# machine:
# - agent: a throwaway identity (example pair_throwaway), SMTP 127.0.0.1:1 (refused, so the
#   send retry runs), no controller; STUN has no network, so it asks again every 60 s.
# - bot: `init` with a made-up token; api.telegram.org points to scripts/measure/fake-telegram.py
#   on 127.0.0.1 with a throwaway certificate (SSL_CERT_FILE), which holds each getUpdates for
#   its 50 s timeout like a quiet chat. No owner is bound and IMAP has no network.
# - helper: example measure_stream, the real X11 capture and tiler at 15 frames a second on a
#   1920x1080 Xvfb screen: static, a 512x512 square of random pixels, and 1080x1080 of them.
#   The square is drawn by a second process, so its CPU does not count.
set -eu

SECS=${1:-60}
WARM=${WARM:-10}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
REL=$TARGET/release
WORK=$(mktemp -d)
TICK=$(getconf CLK_TCK)
PIDS=""

cleanup() {
    for p in $PIDS; do kill "$p" 2>/dev/null || true; done
    pkill -f "$ROOT/scripts/measure/fake-telegram.py" 2>/dev/null || true
    sleep 1
    rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

cd "$ROOT"
cargo build -q --release --locked -p devicemesh-agent -p devicemesh-bot -p devicemesh-desktop
cargo build -q --release --locked -p devicemesh-agent --example pair_throwaway
cargo build -q --release --locked -p devicemesh-desktop --example measure_stream

ticks() { awk '{print $14 + $15}' "/proc/$1/stat"; }
status() { awk -v k="$2:" '$1 == k {print $2}' "/proc/$1/status"; }
mib() { awk -v kb="$1" 'BEGIN {printf "%.1f", kb / 1024}'; }

# measure NAME PID: CPU over SECS after WARM seconds, then memory and threads.
measure() {
    sleep "$WARM"
    t0=$(ticks "$2")
    sleep "$SECS"
    t1=$(ticks "$2")
    awk -v n="$1" -v d=$((t1 - t0)) -v hz="$TICK" -v s="$SECS" \
        -v rss="$(mib "$(status "$2" VmRSS)")" -v anon="$(mib "$(status "$2" RssAnon)")" \
        -v th="$(status "$2" Threads)" \
        'BEGIN {printf "%s: RSS %s MiB (%s MiB anonymous), %d threads, CPU %.2f s in %d s (%.3f %% of one core)\n",
            n, rss, anon, th, d / hz, s, 100 * d / hz / s}'
}

echo "Date: $(date -u +%Y-%m-%dT%H:%MZ)"
echo "Commit: $(git rev-parse --short HEAD)$(git diff --quiet HEAD || echo ' (with local changes)')"
echo "Machine: $(nproc) CPUs, $(awk -F': ' '/model name/ {print $2; exit}' /proc/cpuinfo), kernel $(uname -r), $(awk '/MemTotal/ {printf "%.0f GiB", $2 / 1048576}' /proc/meminfo)"
echo "Measure: ${WARM} s after start, then ${SECS} s"
echo

for b in devicemesh-agent devicemesh-bot devicemesh-desktop; do
    strip -o "$WORK/$b" "$REL/$b"
    printf '%s: %s bytes, stripped %s bytes\n' "$b" "$(stat -c %s "$REL/$b")" "$(stat -c %s "$WORK/$b")"
done
echo

# Agent.
"$REL/examples/pair_throwaway" "$WORK/agent" >/dev/null
# shellcheck disable=SC2016 # expanded by the inner shell
unshare -n sh -c 'ip link set lo up && exec "$0" --config "$1" run' \
    "$REL/devicemesh-agent" "$WORK/agent" >"$WORK/agent.log" 2>&1 &
AGENT=$!
PIDS="$PIDS $AGENT"
measure "agent idle" "$AGENT"
kill "$AGENT"

# Bot, against the stand-in Bot API.
cd "$WORK"
openssl req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 1 -subj /CN=measure-ca \
    -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout tg.key -out tg.csr -subj /CN=api.telegram.org 2>/dev/null
printf 'subjectAltName=DNS:api.telegram.org\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >tg.ext
openssl x509 -req -in tg.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out tg.pem -days 1 -extfile tg.ext 2>/dev/null
printf '127.0.0.1 localhost api.telegram.org\n' >hosts
cd "$ROOT"
DEVICEMESH_BOT_TOKEN=123456:measure DEVICEMESH_MAIL_PASSWORD=measuremeasureme \
    "$REL/devicemesh-bot" --config "$WORK/bot" init --bot measure_bot --mail owner@example.com >/dev/null
# shellcheck disable=SC2016 # expanded by the inner shell
unshare -n -m sh -c '
    ip link set lo up
    mount --bind "$1/hosts" /etc/hosts
    python3 "$2" "$1/tg.pem" "$1/tg.key" >"$1/telegram.log" 2>&1 &
    sleep 1
    exec env -u HTTPS_PROXY -u HTTP_PROXY -u ALL_PROXY -u https_proxy -u http_proxy -u all_proxy \
        SSL_CERT_FILE="$1/ca.pem" "$3" --config "$1/bot" run' \
    sh "$WORK" "$ROOT/scripts/measure/fake-telegram.py" "$REL/devicemesh-bot" >"$WORK/bot.log" 2>&1 &
BOT=$!
PIDS="$PIDS $BOT"
measure "bot idle" "$BOT"
polls=$(grep -c '^getUpdates$' "$WORK/telegram.log" || true)
echo "bot: $polls getUpdates calls reached the stand-in Bot API"
kill "$BOT"
echo

# Helper capture path on Xvfb.
DISP=:$((90 + $$ % 9))
Xvfb "$DISP" -screen 0 1920x1080x24 -nolisten tcp -noreset >/dev/null 2>&1 &
PIDS="$PIDS $!"
sleep 2
for case in static 512 1080; do
    if [ "$case" != static ]; then
        DISPLAY=$DISP "$REL/examples/measure_stream" draw $((WARM + SECS + 5)) "$case" &
        DRAW=$!
        PIDS="$PIDS $DRAW"
    fi
    DISPLAY=$DISP "$REL/examples/measure_stream" capture $((WARM + SECS + 2)) >"$WORK/stream.out" &
    CAP=$!
    PIDS="$PIDS $CAP"
    measure "helper capture, $case" "$CAP"
    wait "$CAP"
    echo "  $(cat "$WORK/stream.out")"
    if [ "$case" != static ]; then kill "$DRAW" 2>/dev/null || true; fi
done
