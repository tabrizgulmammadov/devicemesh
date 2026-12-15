#!/usr/bin/env bash
# ADR 0028 Plan step 1: run examples/wayland.rs on a headless sway with xdg-desktop-portal-wlr.
#
# Ubuntu 24.04 packages, run time: sway xdg-desktop-portal xdg-desktop-portal-wlr pipewire
# wireplumber dbus foot. Build: libpipewire-0.3-dev libclang-dev clang pkg-config.
# sway itself needs no GPU (wlroots draws with pixman), but xdg-desktop-portal-wlr 0.7.1 fails
# ScreenCast.Start when screencopy v3 offers no DMA-BUF format ("unable to receive a valid format
# from wlr_screencopy"), and pixman offers none. So step 1 needs WLR_RENDERER=gles2 on a GPU, or
# on a virtual one: CI sets WLR_RENDER_DRM_DEVICE to the vkms card node, where Mesa draws with
# kms_swrast, and loads vgem for the render node that the portal opens (ADR 0028, Spike results).
# No systemd user session is needed.
#
# Usage:
#   wayland-headless.sh
#       Build the example and run the measurements (exit code 1 if one fails):
#       1. ScreenCast with persist_mode 2, xdg-desktop-portal-wlr picks HEADLESS-1 (no chooser).
#       2. The same with the restore token in a new D-Bus session, compositor and portal, and a
#          chooser that records each call: it must not be called.
#       3. RemoteDesktop: expected to fail, wlroots has no RemoteDesktop portal.
#   wayland-headless.sh run [--chooser none|logged] -- COMMAND [ARGS...]
#       Run one command inside a fresh headless session. WL_WORK names the folder that keeps
#       the portal permission store and the logs between runs (default: a new temporary one).
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)

cpu_ns() { # CPU time of a process and its threads in ns, or 0 when it is gone.
  local total=0 f v
  for f in /proc/"$1"/task/*/schedstat; do
    read -r v _ <"$f" 2>/dev/null || continue
    total=$((total + v))
  done
  echo "$total"
}

wait_for() { # wait_for SECONDS DESCRIPTION COMMAND...
  local secs=$1 what=$2
  shift 2
  for _ in $(seq $((secs * 10))); do
    if "$@" >/dev/null 2>&1; then return 0; fi
    sleep 0.1
  done
  echo "error: $what did not start in $secs s" >&2
  return 1
}

has_name() {
  dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
    org.freedesktop.DBus.NameHasOwner "string:$1" | grep -q 'boolean true'
}

portal_version() {
  dbus-send --session --print-reply --dest=org.freedesktop.portal.Desktop \
    /org/freedesktop/portal/desktop org.freedesktop.DBus.Properties.Get \
    "string:$1" string:version 2>&1 | awk '/uint32/ {print $3; found=1} END {if (!found) print "none"}'
}

inner() { # Runs inside dbus-run-session.
  local chooser=$1
  shift
  local log=$XDG_RUNTIME_DIR/logs
  mkdir -p "$log"
  pids=() # global: the EXIT trap runs after this function returned
  # shellcheck disable=SC2329 # called by the trap
  cleanup() {
    for p in "${pids[@]}"; do kill "$p" 2>/dev/null || true; done
    wait 2>/dev/null || true
    # xdg-document-portal, started by D-Bus, mounts a FUSE folder here.
    if mountpoint -q "$XDG_RUNTIME_DIR/doc" 2>/dev/null; then
      fusermount3 -u "$XDG_RUNTIME_DIR/doc" 2>/dev/null || true
    fi
  }
  trap cleanup EXIT

  if [ "$WLR_BACKENDS" = headless ]; then
    echo "output $WL_OUTPUT mode 1920x1080@60Hz" >"$XDG_RUNTIME_DIR/sway.conf"
  else
    : >"$XDG_RUNTIME_DIR/sway.conf" # a real output keeps its preferred mode
  fi
  sway -c "$XDG_RUNTIME_DIR/sway.conf" >"$log/sway.log" 2>&1 &
  pids+=($!)
  local sway_pid=$!
  wait_for 10 sway compgen -G "$XDG_RUNTIME_DIR/wayland-*[0-9]" || { tail -n 30 "$log/sway.log" >&2; return 1; }
  WAYLAND_DISPLAY=$(basename "$(compgen -G "$XDG_RUNTIME_DIR/wayland-*[0-9]" | head -n1)")
  export WAYLAND_DISPLAY
  wait_for 10 "sway IPC" compgen -G "$XDG_RUNTIME_DIR/sway-ipc.*.sock"
  SWAYSOCK=$(compgen -G "$XDG_RUNTIME_DIR/sway-ipc.*.sock" | head -n1)
  export SWAYSOCK

  pipewire >"$log/pipewire.log" 2>&1 &
  pids+=($!)
  local pw_pid=$!
  wait_for 10 pipewire test -S "$XDG_RUNTIME_DIR/pipewire-0"
  wireplumber >"$log/wireplumber.log" 2>&1 &
  pids+=($!)
  local wp_pid=$!
  sleep 1
  kill -0 "$wp_pid" 2>/dev/null || { echo "error: wireplumber stopped, see $log/wireplumber.log" >&2; return 1; }

  local conf=$XDG_RUNTIME_DIR/xdpw.conf
  if [ "$chooser" = logged ]; then
    # dmenu type: xdpw writes the outputs to stdin and reads the chosen line.
    cat >"$conf" <<EOF
[screencast]
chooser_type=dmenu
chooser_cmd=sh -c 'echo called >>"$WL_WORK/chooser-calls"; head -n1'
EOF
  else
    cat >"$conf" <<EOF
[screencast]
chooser_type=none
output_name=$WL_OUTPUT
EOF
  fi
  # xdg-desktop-portal-wlr 0.7.1 returns a restore token only with this set
  # (src/screencast/screencast.c, setup_target); without it persist_mode becomes 0.
  XDPW_PERSIST_MODE=permanent /usr/libexec/xdg-desktop-portal-wlr -l DEBUG -c "$conf" >"$log/xdpw.log" 2>&1 &
  pids+=($!)
  local xdpw_pid=$!
  wait_for 10 xdg-desktop-portal-wlr has_name org.freedesktop.impl.portal.desktop.wlr
  /usr/libexec/xdg-desktop-portal -v >"$log/portal.log" 2>&1 &
  pids+=($!)
  wait_for 20 xdg-desktop-portal has_name org.freedesktop.portal.Desktop

  # Something that changes every 30 ms, because wlroots sends a frame only on damage.
  foot sh -c 'while :; do date +%T.%N; sleep 0.03; done' >"$log/foot.log" 2>&1 &
  pids+=($!)
  sleep 1

  if [ "$WLR_RENDERER" = pixman ]; then
    echo "note: WLR_RENDERER=pixman; xdg-desktop-portal-wlr 0.7.1 then fails ScreenCast.Start" \
      "(screencopy offers no DMA-BUF format)"
  fi
  echo "backend: $WLR_BACKENDS ${WLR_DRM_DEVICES:-}, renderer: $WLR_RENDERER, output: $WL_OUTPUT"
  echo "sway: $(sway --version) on $WAYLAND_DISPLAY, outputs: $(swaymsg -t get_outputs -r | grep -o '"name": "[^"]*"' | cut -d'"' -f4 | tr '\n' ' ')"
  local i
  for i in ScreenCast RemoteDesktop Screenshot; do
    echo "portal org.freedesktop.portal.$i version: $(portal_version "org.freedesktop.portal.$i")"
  done
  if dbus-send --session --print-reply --dest=org.freedesktop.portal.Desktop \
    /org/freedesktop/portal/desktop org.freedesktop.DBus.Introspectable.Introspect |
    grep -q 'org.freedesktop.host.portal.Registry'; then
    echo "portal org.freedesktop.host.portal.Registry: present"
  else
    echo "portal org.freedesktop.host.portal.Registry: absent"
  fi

  local before_sway before_xdpw before_pw
  before_sway=$(cpu_ns "$sway_pid")
  before_xdpw=$(cpu_ns "$xdpw_pid")
  before_pw=$(cpu_ns "$pw_pid")
  local rc=0
  "$@" || rc=$?
  echo "cpu_ms during the run: sway $((($(cpu_ns "$sway_pid") - before_sway) / 1000000))," \
    "xdg-desktop-portal-wlr $((($(cpu_ns "$xdpw_pid") - before_xdpw) / 1000000))," \
    "pipewire $((($(cpu_ns "$pw_pid") - before_pw) / 1000000))"
  echo "xdpw: $(grep -c 'output chooser called' "$log/xdpw.log" || true) chooser call(s)," \
    "$(grep -c 'restore data available' "$log/xdpw.log" || true) restore(s)"
  if [ "$rc" -ne 0 ]; then
    echo "--- last lines of the logs ($log)"
    tail -n 15 "$log"/*.log
  fi
  mkdir -p "$WL_WORK/logs"
  cp -r "$log" "$WL_WORK/logs/$(date +%s%N)"
  return "$rc"
}

run() {
  local chooser=none
  while [ $# -gt 0 ]; do
    case $1 in
      --chooser) chooser=$2; shift 2 ;;
      --) shift; break ;;
      *) break ;;
    esac
  done
  [ $# -gt 0 ] || { echo "usage: $0 run [--chooser none|logged] -- COMMAND [ARGS...]" >&2; return 2; }
  : "${WL_WORK:=$(mktemp -d)}"
  export WL_WORK
  # The permission store (restore tokens) lives in XDG_DATA_HOME, kept between runs.
  export XDG_DATA_HOME=$WL_WORK/data XDG_CONFIG_HOME=$WL_WORK/config XDG_STATE_HOME=$WL_WORK/state
  # WirePlumber 0.4's Bluetooth monitor loads its logind module, and WirePlumber then
  # disconnects where no systemd-logind runs (a container). Screen casting needs no Bluetooth.
  mkdir -p "$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d"
  echo '-- Bluetooth off (wayland-headless.sh)' \
    >"$XDG_CONFIG_HOME/wireplumber/bluetooth.lua.d/90-enable-all.lua"
  XDG_RUNTIME_DIR=$(mktemp -d "$WL_WORK/run.XXXXXX")
  chmod 0700 "$XDG_RUNTIME_DIR"
  export XDG_RUNTIME_DIR
  export XDG_CURRENT_DESKTOP=sway XDG_SESSION_TYPE=wayland
  # The caller may set WLR_BACKENDS, WLR_RENDERER, WLR_DRM_DEVICES and WL_OUTPUT. CI runs sway on
  # the drm backend on the vkms card, whose output is Virtual-1.
  export WLR_BACKENDS=${WLR_BACKENDS:-headless} WLR_LIBINPUT_NO_DEVICES=1 \
    WLR_RENDERER=${WLR_RENDERER:-pixman} WLR_HEADLESS_OUTPUTS=1 WL_OUTPUT=${WL_OUTPUT:-HEADLESS-1}
  unset DISPLAY WAYLAND_DISPLAY SWAYSOCK DBUS_SESSION_BUS_ADDRESS
  dbus-run-session -- "$here/wayland-headless.sh" _inner "$chooser" "$@"
}

measure() {
  local start=$SECONDS failed=0
  (cd "$here" && cargo build --release --locked --example wayland)
  local bin=${CARGO_TARGET_DIR:-$here/target}/release/examples/wayland
  WL_WORK=$(mktemp -d)
  export WL_WORK
  local token=$WL_WORK/token out

  echo "== 1. ScreenCast, persist_mode 2, no chooser"
  run --chooser none -- "$bin" --frames 90 --fps 15 --token-file "$token" || failed=1

  echo "== 2. Restore token in a new session; the chooser must not be called"
  run --chooser logged -- "$bin" --frames 30 --fps 15 --token-file "$token" || failed=1
  if [ ! -s "$token" ]; then
    echo "check: step 1 returned no restore token, so step 2 tested nothing"
    failed=1
  elif [ -s "$WL_WORK/chooser-calls" ]; then
    echo "check: the chooser was called $(wc -l <"$WL_WORK/chooser-calls") time(s), the token did not restore"
    failed=1
  else
    echo "check: restored without the chooser"
  fi

  echo "== 3. RemoteDesktop (expected to fail on wlroots)"
  out=$(run --chooser none -- "$bin" --remote-desktop --frames 10 2>&1) && rc=0 || rc=$?
  echo "$out"
  if [ "$rc" -ne 0 ] && grep -q '^error: RemoteDesktop' <<<"$out"; then
    echo "check: RemoteDesktop is not available, as expected"
  else
    echo "check: unexpected RemoteDesktop result (exit $rc)"
    failed=1
  fi

  echo "== done in $((SECONDS - start)) s, logs in $WL_WORK/logs"
  return "$failed"
}

case ${1:-measure} in
  measure) measure ;;
  run) shift; run "$@" ;;
  _inner) shift; inner "$@" ;;
  *) echo "usage: $0 [measure | run [--chooser none|logged] -- COMMAND...]" >&2; exit 2 ;;
esac
