#!/usr/bin/env bash
# oci-warp-remediate.sh - Best-effort WARP/proxy recovery for chinibot on OCI.
#
# What it does:
#   - Verifies WARP egress through the local SOCKS proxy returns warp=on.
#   - Optionally probes yt-dlp extraction for YouTube bot-check/Login Required.
#   - If unhealthy, restarts warp-svc and warp-proxy, then rechecks.
#
# It does NOT guarantee a new WARP exit IP; reconnect/restart is best-effort.
# It does NOT touch global proxy settings or WARP tunnel mode.
#
# Usage:
#   sudo /opt/discordbot/bin/oci-warp-remediate.sh
#   sudo /opt/discordbot/bin/oci-warp-remediate.sh --probe-ytdlp
#
# Optional env vars:
#   WARP_PROXY=socks5h://127.0.0.1:40000
#   TRACE_URL=https://cloudflare.com/cdn-cgi/trace
#   CURL_TIMEOUT=10
#   YTDLP_BIN=/usr/local/bin/yt-dlp
#   YTDLP_TEST_URL=https://www.youtube.com/watch?v=jNQXAC9IVRw
#   YTDLP_TIMEOUT=90
#   ROTATE_COOLDOWN_SECONDS=900
#   STATE_DIR=/var/lib/chinibot

set -u -o pipefail

WARP_SVC_UNIT="warp-svc"
WARP_PROXY_UNIT="warp-proxy"
WARP_PROXY="${WARP_PROXY:-socks5h://127.0.0.1:40000}"
TRACE_URL="${TRACE_URL:-https://cloudflare.com/cdn-cgi/trace}"
CURL_TIMEOUT="${CURL_TIMEOUT:-10}"
YTDLP_BIN="${YTDLP_BIN:-/usr/local/bin/yt-dlp}"
YTDLP_TEST_URL="${YTDLP_TEST_URL:-https://www.youtube.com/watch?v=jNQXAC9IVRw}"
YTDLP_TIMEOUT="${YTDLP_TIMEOUT:-90}"
ROTATE_COOLDOWN_SECONDS="${ROTATE_COOLDOWN_SECONDS:-900}"
STATE_DIR="${STATE_DIR:-/var/lib/chinibot}"
COOLDOWN_FILE="$STATE_DIR/warp-rotate.cooldown"
LOCK_FILE="/run/lock/chinibot-warp-remediate.lock"

PROBE_YTDLP=0
if [ "${1:-}" = "--probe-ytdlp" ]; then
  PROBE_YTDLP=1
fi

log() { printf '%s %s\n' "$(date -u '+%Y-%m-%dT%H:%M:%SZ')" "$*"; }
have() { command -v "$1" >/dev/null 2>&1; }

require_root() {
  if [ "$(id -u)" -ne 0 ]; then
    log "ERROR: run as root (sudo)"
    exit 1
  fi
}

acquire_lock() {
  mkdir -p "$(dirname "$LOCK_FILE")"
  exec 9>"$LOCK_FILE"
  if ! flock -n 9; then
    log "INFO: another remediation run is in progress; exiting"
    exit 0
  fi
}

cooldown_active() {
  [ -f "$COOLDOWN_FILE" ] || return 1
  local now last
  now="$(date +%s)"
  last="$(cat "$COOLDOWN_FILE" 2>/dev/null || echo 0)"
  case "$last" in ''|*[!0-9]*) last=0 ;; esac
  [ $((now - last)) -lt "$ROTATE_COOLDOWN_SECONDS" ]
}

mark_cooldown() {
  mkdir -p "$STATE_DIR"
  date +%s > "$COOLDOWN_FILE"
}

check_warp_trace() {
  local trace
  trace="$(curl -fsS --max-time "$CURL_TIMEOUT" -x "$WARP_PROXY" "$TRACE_URL" 2>/dev/null || true)"
  if printf '%s\n' "$trace" | grep -q '^warp=on$'; then
    log "OK: warp=on via $WARP_PROXY ($(printf '%s\n' "$trace" | grep -E '^(ip|colo|loc)=' | tr '\n' ' '))"
    return 0
  fi
  log "WARN: WARP trace did not report warp=on via $WARP_PROXY"
  return 1
}

check_ytdlp_probe() {
  [ "$PROBE_YTDLP" -eq 1 ] || return 0
  if [ ! -x "$YTDLP_BIN" ]; then
    log "WARN: yt-dlp not found at $YTDLP_BIN; skipping probe"
    return 0
  fi

  local out rc
  out="$(mktemp)"
  if timeout "$YTDLP_TIMEOUT" sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --no-playlist       -f 'ba[abr>0][vcodec=none]/ba/best'       --proxy "$WARP_PROXY"       --extractor-args 'youtube:player_client=visionos'       -J "$YTDLP_TEST_URL" >"$out" 2>&1; then
    rc=0
  else
    rc=$?
  fi

  if [ "$rc" -eq 0 ]; then
    log "OK: yt-dlp visionos probe succeeded"
    rm -f "$out"
    return 0
  fi

  if grep -qiE 'Sign in to confirm you|LOGIN_REQUIRED|confirm you.+not a bot|use --cookies' "$out"; then
    log "WARN: yt-dlp probe hit bot-check/Login Required (possible bad WARP egress)"
    rm -f "$out"
    return 2
  fi

  log "WARN: yt-dlp probe failed for non-botcheck reason (rc=$rc); not rotating WARP"
  tail -n 20 "$out" || true
  rm -f "$out"
  return 0
}

restart_warp_stack() {
  log "ACTION: restarting $WARP_SVC_UNIT and $WARP_PROXY_UNIT"
  systemctl restart "$WARP_SVC_UNIT"
  sleep 5
  systemctl restart "$WARP_PROXY_UNIT"
  sleep 5
}

main() {
  require_root
  acquire_lock

  for cmd in curl grep systemctl timeout flock sudo date mktemp; do
    if ! have "$cmd"; then
      log "ERROR: missing command: $cmd"
      exit 1
    fi
  done

  if check_warp_trace; then
    check_ytdlp_probe
    probe_rc=$?
    if [ "$probe_rc" -eq 0 ]; then
      exit 0
    fi
  else
    probe_rc=1
  fi

  if cooldown_active; then
    log "WARN: remediation needed but cooldown is active (${ROTATE_COOLDOWN_SECONDS}s); skipping restart"
    exit 1
  fi

  restart_warp_stack
  mark_cooldown

  if check_warp_trace; then
    if [ "$PROBE_YTDLP" -eq 1 ]; then
      check_ytdlp_probe || true
    fi
    log "OK: WARP recovered after restart (new IP not guaranteed)"
    exit 0
  fi

  log "ERROR: WARP still unhealthy after restart"
  exit 1
}

main "$@"
