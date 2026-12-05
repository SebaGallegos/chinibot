#!/usr/bin/env bash
# oci-healthcheck.sh - Diagnostic healthcheck for chinibot on OCI.
#
# Checks core services, WARP egress, bot proxy env, and yt-dlp config.
# Read-only: does not modify system state.
#
# Usage:
#   sudo /opt/discordbot/bin/oci-healthcheck.sh
#
# Exit code:
#   0 = all critical checks passed
#   1 = one or more critical checks failed

set -u -o pipefail

BOT_UNIT="discord-bot"
WARP_SVC_UNIT="warp-svc"
WARP_PROXY_UNIT="warp-proxy"
POT_UNIT="bgutil-pot"

WARP_PROXY="${WARP_PROXY:-socks5h://127.0.0.1:40000}"
TRACE_URL="${TRACE_URL:-https://cloudflare.com/cdn-cgi/trace}"
YTDLP_CONF="${YTDLP_CONF:-/etc/yt-dlp.conf}"
CURL_TIMEOUT="${HEALTHCHECK_CURL_TIMEOUT:-10}"

failures=0
warnings=0

ok()   { printf '[OK]   %s\n' "$*"; }
warn() { printf '[WARN] %s\n' "$*"; warnings=$((warnings + 1)); }
fail() { printf '[FAIL] %s\n' "$*"; failures=$((failures + 1)); }

have() { command -v "$1" >/dev/null 2>&1; }

unit_is_active() {
  local unit="$1"
  [ "$(systemctl is-active "$unit" 2>/dev/null || true)" = "active" ]
}

check_commands() {
  local missing=""
  local cmd
  for cmd in systemctl curl grep tr date; do
    if ! have "$cmd"; then
      missing="$missing $cmd"
    fi
  done
  if [ -n "$missing" ]; then
    fail "missing required command(s):$missing"
  fi
}

check_units() {
  if unit_is_active "$BOT_UNIT"; then ok "$BOT_UNIT is active"; else fail "$BOT_UNIT is not active"; fi
  if unit_is_active "$WARP_SVC_UNIT"; then ok "$WARP_SVC_UNIT is active"; else fail "$WARP_SVC_UNIT is not active"; fi
  if unit_is_active "$WARP_PROXY_UNIT"; then ok "$WARP_PROXY_UNIT is active"; else fail "$WARP_PROXY_UNIT is not active"; fi
  if unit_is_active "$POT_UNIT"; then ok "$POT_UNIT is active"; else warn "$POT_UNIT is not active (PO token generation may be unavailable)"; fi
}

check_warp_egress() {
  local trace
  if ! have curl; then
    fail "curl is not installed; cannot verify WARP egress"
    return
  fi
  trace="$(curl -fsS --max-time "$CURL_TIMEOUT" -x "$WARP_PROXY" "$TRACE_URL" 2>/dev/null || true)"
  if printf '%s\n' "$trace" | grep -q '^warp=on$'; then
    ok "WARP egress is active through $WARP_PROXY"
  else
    fail "WARP egress check did not return warp=on through $WARP_PROXY"
  fi
}

check_bot_proxy_env() {
  local main_pid environ
  main_pid="$(systemctl show -p MainPID --value "$BOT_UNIT" 2>/dev/null || true)"
  case "$main_pid" in
    ''|*[!0-9]*)
      fail "cannot read $BOT_UNIT MainPID"
      return
      ;;
  esac
  if [ "$main_pid" -eq 0 ]; then
    fail "$BOT_UNIT has no running main process"
    return
  fi
  environ="/proc/$main_pid/environ"
  if [ ! -r "$environ" ]; then
    fail "cannot read $environ (run as root or with sudo)"
    return
  fi
  if tr '\0' '\n' < "$environ" | grep -qF "YTDLP_PROXY=$WARP_PROXY"; then
    ok "$BOT_UNIT process has YTDLP_PROXY configured"
  else
    warn "$BOT_UNIT process does not have YTDLP_PROXY=$WARP_PROXY"
  fi
}

check_ytdlp_conf() {
  if [ ! -r "$YTDLP_CONF" ]; then
    warn "$YTDLP_CONF is missing or not readable"
    return
  fi
  if grep -qF -- "--proxy $WARP_PROXY" "$YTDLP_CONF"; then
    ok "$YTDLP_CONF has the local WARP proxy configured"
  else
    warn "$YTDLP_CONF does not contain --proxy $WARP_PROXY"
  fi
}

main() {
  printf 'chinibot OCI healthcheck\n'
  printf 'Time: %s\n\n' "$(date -u '+%Y-%m-%dT%H:%M:%SZ')"

  check_commands
  check_units
  check_warp_egress
  check_bot_proxy_env
  check_ytdlp_conf

  printf '\nSummary: %d failure(s), %d warning(s)\n' "$failures" "$warnings"
  if [ "$failures" -gt 0 ]; then
    exit 1
  fi
  exit 0
}

main "$@"
