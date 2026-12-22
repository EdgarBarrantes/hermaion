#!/bin/sh
# Runs the browser tests in a network namespace that has loopback only, so Chrome cannot reach
# the internet. The second unshare gives the caller's own user id back: Chrome's sandbox
# refuses to run as (mapped) root. Without a display or a session bus it cannot reach the
# desktop's clipboard either.
cd "$(dirname "$0")/.." || exit 1
unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS
E2E_UID="$(id -u)" E2E_GID="$(id -g)" exec unshare -Urn sh -c '
  ip link set lo up || exit 1
  exec unshare -U --map-user="$E2E_UID" --map-group="$E2E_GID" \
    node node_modules/vitest/vitest.mjs run --config e2e/vitest.config.ts "$@"
' sh "$@"
