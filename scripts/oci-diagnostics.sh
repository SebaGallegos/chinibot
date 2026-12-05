#!/usr/bin/env bash
# oci-diagnostics.sh - Diagnostic script for chinibot on OCI.
#
# Checks WARP/proxy, yt-dlp, bgutil-pot, systemd services, config, and runs
# extraction tests (including visionos/default fallback) to help debug
# YouTube cookie / bot-check / 403 issues.
#
# Usage:
#   sudo bash scripts/oci-diagnostics.sh [TEST_URL]
#   sudo bash /tmp/oci-diagnostics.sh [TEST_URL]
#
# Optional env vars:
#   TEST_URL                     YouTube URL to test (default: stable short video)
#   HEALTHCHECK_CURL_TIMEOUT     Curl timeout in seconds (default: 10)
#   YTDLP_TIMEOUT                yt-dlp test timeout in seconds (default: 90)

set -u -o pipefail

BOT_UNIT="discord-bot"
WARP_SVC_UNIT="warp-svc"
WARP_PROXY_UNIT="warp-proxy"
POT_UNIT="bgutil-pot"

WARP_PROXY="${WARP_PROXY:-socks5h://127.0.0.1:40000}"
TRACE_URL="https://cloudflare.com/cdn-cgi/trace"
YTDLP_CONF="/etc/yt-dlp.conf"
YTDLP_BIN="${YTDLP_BIN:-/usr/local/bin/yt-dlp}"
TEST_URL="${1:-${TEST_URL:-https://www.youtube.com/watch?v=jNQXAC9IVRw}}"
CURL_TIMEOUT="${HEALTHCHECK_CURL_TIMEOUT:-10}"
YTDLP_TIMEOUT="${YTDLP_TIMEOUT:-90}"
AUDIO_FORMAT="ba[abr>0][vcodec=none]/ba/best"

failures=0
warnings=0

section() { printf '\n== %s ==\n' "$*"; }
ok()      { printf '[OK]   %s\n' "$*"; }
warn()    { printf '[WARN] %s\n' "$*"; warnings=$((warnings + 1)); }
fail()    { printf '[FAIL] %s\n' "$*"; failures=$((failures + 1)); }
info()    { printf '[INFO] %s\n' "$*"; }

have() { command -v "$1" >/dev/null 2>&1; }

redact_env() {
  sed -E 's/(DISCORD_TOKEN|TOKEN|SECRET|PASSWORD|API_KEY|COOKIE)=([^ ]*)/\1=[REDACTED]/g'
}

unit_active() {
  local unit="$1"
  [ "$(systemctl is-active "$unit" 2>/dev/null || true)" = "active" ]
}

print_cmd() {
  printf '+'
  printf ' %q' "$@"
  printf '\n'
}

LAST_OUT=""
LAST_ERR=""
LAST_RC=0
LAST_ELAPSED=0

run_capture() {
  # run_capture <label> <timeout_secs> <cmd...>
  local label="$1"; shift
  local tmo="$1"; shift
  local out err rc start end elapsed
  out="$(mktemp)"
  err="$(mktemp)"
  start="$(date +%s)"
  if timeout "$tmo" "$@" >"$out" 2>"$err"; then
    rc=0
  else
    rc=$?
  fi
  end="$(date +%s)"
  elapsed=$((end - start))
  printf '[INFO] %s exit=%s elapsed=%ss stdout_bytes=%s stderr_bytes=%s\n'     "$label" "$rc" "$elapsed" "$(wc -c <"$out" | tr -d ' ')" "$(wc -c <"$err" | tr -d ' ')"
  printf -- '--- %s stderr (tail 60) ---\n' "$label"
  tail -n 60 "$err" | redact_env || true
  printf -- '--- %s key matches ---\n' "$label"
  grep -inE 'cookie|sign in|login_required|confirm you|bot|403|forbidden|unavailable|player_client|visionos|po token|bgutil|format is not available|unable to extract|ERROR|WARNING' "$err" | tail -n 40 || true
  printf -- '--- end %s ---\n' "$label"
  LAST_OUT="$out"
  LAST_ERR="$err"
  LAST_RC="$rc"
  LAST_ELAPSED="$elapsed"
}

cleanup_last() {
  [ -n "${LAST_OUT:-}" ] && rm -f "$LAST_OUT"
  [ -n "${LAST_ERR:-}" ] && rm -f "$LAST_ERR"
  LAST_OUT=""
  LAST_ERR=""
}

section "Environment"
date -u '+Time (UTC): %Y-%m-%dT%H:%M:%SZ' || true
hostnamectl --static 2>/dev/null || hostname || true
uname -a || true
uptime || true
id || true

section "Required commands"
for cmd in systemctl curl grep sed awk tail timeout tr wc find ss; do
  if have "$cmd"; then ok "$cmd present ($(command -v "$cmd"))"; else warn "$cmd missing"; fi
done

section "Binaries / versions"
if [ -x "$YTDLP_BIN" ]; then
  ok "yt-dlp found: $YTDLP_BIN"
  "$YTDLP_BIN" --version || warn "could not read yt-dlp version"
else
  fail "yt-dlp not found at $YTDLP_BIN"
fi

if have ffmpeg; then ffmpeg -version | head -n 1 || true; else warn "ffmpeg not found"; fi
if have deno; then deno --version | head -n 2 || true; else warn "deno not found"; fi
if have warp-cli; then warp-cli --version 2>&1 | head -n 5 || true; else warn "warp-cli not found"; fi

section "Latest upstream releases (GitHub API)"
if have curl; then
  ytdlp_latest="$(curl -fsSL --max-time "$CURL_TIMEOUT" https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest 2>/dev/null | grep -m1 '"tag_name"' | sed -E 's/.*"([^"]+)".*/\1/' || true)"
  bgutil_latest="$(curl -fsSL --max-time "$CURL_TIMEOUT" https://api.github.com/repos/Brainicism/bgutil-ytdlp-pot-provider/releases/latest 2>/dev/null | grep -m1 '"tag_name"' | sed -E 's/.*"([^"]+)".*/\1/' || true)"
  [ -n "$ytdlp_latest" ] && info "yt-dlp latest: $ytdlp_latest" || warn "could not fetch yt-dlp latest release"
  [ -n "$bgutil_latest" ] && info "bgutil-ytdlp-pot-provider latest: $bgutil_latest" || warn "could not fetch bgutil latest release"
else
  warn "curl missing; skipping latest release checks"
fi

section "Systemd services"
for unit in "$BOT_UNIT" "$WARP_SVC_UNIT" "$WARP_PROXY_UNIT" "$POT_UNIT"; do
  if unit_active "$unit"; then
    ok "$unit is active"
  else
    if [ "$unit" = "$POT_UNIT" ]; then
      warn "$unit is not active"
    else
      fail "$unit is not active"
    fi
  fi
  systemctl --no-pager --full status "$unit" -n 20 2>&1 | sed -n '1,25p' | redact_env || true
  echo
done

section "WARP status / egress"
if have warp-cli; then
  warp-cli --accept-tos status 2>&1 | sed -n '1,40p' || warn "warp-cli status failed"
  warp-cli --accept-tos settings 2>&1 | grep -iE 'mode|proxy|port|connect|dns' | sed -n '1,40p' || true
else
  warn "warp-cli not found"
fi

if have curl; then
  trace="$(curl -fsS --max-time "$CURL_TIMEOUT" -x "$WARP_PROXY" "$TRACE_URL" 2>/dev/null || true)"
  if printf '%s\n' "$trace" | grep -q '^warp=on$'; then
    ok "WARP trace through $WARP_PROXY reports warp=on"
  else
    fail "WARP trace through $WARP_PROXY did not report warp=on"
  fi
  printf '%s\n' "$trace" | grep -E '^(warp|ip|loc|colo)=' || true
else
  fail "curl missing; cannot verify WARP trace"
fi

if have ss; then
  ss -ltnp 2>/dev/null | grep ':40000' || warn "port 40000 not found in listening sockets"
fi

section "Config files"
if [ -r "$YTDLP_CONF" ]; then
  ok "$YTDLP_CONF readable"
  printf -- '--- %s ---\n' "$YTDLP_CONF"
  sed -n '1,200p' "$YTDLP_CONF" | redact_env
  printf -- '--- end %s ---\n' "$YTDLP_CONF"
else
  warn "$YTDLP_CONF missing or not readable"
fi

if have systemctl; then
  info "discord-bot Environment (redacted):"
  systemctl show "$BOT_UNIT" -p Environment --value 2>/dev/null | tr ' ' '\n' | redact_env | sed '/^$/d' || true

  main_pid="$(systemctl show -p MainPID --value "$BOT_UNIT" 2>/dev/null || true)"
  if [[ "$main_pid" =~ ^[0-9]+$ ]] && [ "$main_pid" -gt 0 ] && [ -r "/proc/$main_pid/environ" ]; then
    info "discord-bot process has YTDLP_PROXY:"
    tr '\0' '\n' < "/proc/$main_pid/environ" | grep '^YTDLP_PROXY=' | redact_env || warn "YTDLP_PROXY not found in process environ"
  else
    warn "cannot inspect discord-bot process environ (pid=$main_pid)"
  fi
fi

section "bgutil-pot / yt-dlp plugin detection"
if [ -d /opt/discordbot/yt-dlp-plugins ]; then
  info "Plugin dir contents:"
  find /opt/discordbot/yt-dlp-plugins -maxdepth 3 -type f -print | sed -n '1,60p' || true
else
  warn "/opt/discordbot/yt-dlp-plugins not found"
fi

if [ -x "$YTDLP_BIN" ]; then
  info "yt-dlp verbose plugin/provider probe (first matching lines):"
  timeout 60 sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --skip-download "$TEST_URL" 2>&1     | grep -iE 'plugin directories|bgutil|\[pot\]|PO Token|player_client|js-runtimes|proxy'     | sed -n '1,120p' | redact_env || true
fi

section "Recent discord-bot logs (cookie/bot/403/ytdlp hints)"
if have journalctl; then
  journalctl -u "$BOT_UNIT" -n 250 --no-pager 2>&1     | grep -iE 'cookie|sign in|login_required|confirm you|bot|403|forbidden|visionos|player_client|yt-dlp|ytdlp|po token|bgutil|format is not available|ERROR|WARN'     | tail -n 120 | redact_env || info "no matching log lines found"
fi

section "yt-dlp extraction tests"
info "Test URL: $TEST_URL"
info "Audio format: $AUDIO_FORMAT"

if [ ! -x "$YTDLP_BIN" ]; then
  fail "Skipping extraction tests: yt-dlp not found"
else
  section "Test A: visionos (configured client)"
  print_cmd sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --no-playlist -f "$AUDIO_FORMAT" --proxy "$WARP_PROXY" --extractor-args "youtube:player_client=visionos" -J "$TEST_URL"
  run_capture "visionos" "$YTDLP_TIMEOUT" sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --no-playlist -f "$AUDIO_FORMAT" --proxy "$WARP_PROXY" --extractor-args "youtube:player_client=visionos" -J "$TEST_URL"
  if [ "$LAST_RC" -eq 0 ]; then ok "visionos extraction succeeded"; else fail "visionos extraction failed"; fi
  cleanup_last

  section "Test B: default,-visionos (fallback client)"
  print_cmd sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --no-playlist -f "$AUDIO_FORMAT" --proxy "$WARP_PROXY" --extractor-args "youtube:player_client=default,-visionos" -J "$TEST_URL"
  run_capture "default-fallback" "$YTDLP_TIMEOUT" sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --no-playlist -f "$AUDIO_FORMAT" --proxy "$WARP_PROXY" --extractor-args "youtube:player_client=default,-visionos" -J "$TEST_URL"
  if [ "$LAST_RC" -eq 0 ]; then ok "default,-visionos extraction succeeded"; else warn "default,-visionos extraction failed"; fi
  cleanup_last

  section "Test C: using /etc/yt-dlp.conf (real config)"
  print_cmd sudo -u discordbot "$YTDLP_BIN" -v --no-playlist -f "$AUDIO_FORMAT" -J "$TEST_URL"
  run_capture "etc-config" "$YTDLP_TIMEOUT" sudo -u discordbot "$YTDLP_BIN" -v --no-playlist -f "$AUDIO_FORMAT" -J "$TEST_URL"
  if [ "$LAST_RC" -eq 0 ]; then ok "real-config extraction succeeded"; else fail "real-config extraction failed"; fi
  cleanup_last

  section "Test D: visionos without proxy (diagnostic only)"
  print_cmd sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --no-playlist -f "$AUDIO_FORMAT" --extractor-args "youtube:player_client=visionos" -J "$TEST_URL"
  run_capture "visionos-no-proxy" "$YTDLP_TIMEOUT" sudo -u discordbot "$YTDLP_BIN" -v --ignore-config --no-playlist -f "$AUDIO_FORMAT" --extractor-args "youtube:player_client=visionos" -J "$TEST_URL"
  if [ "$LAST_RC" -eq 0 ]; then info "visionos without proxy succeeded"; else warn "visionos without proxy failed (may be expected on OCI IP)"; fi
  cleanup_last
fi

section "Summary"
printf 'Failures: %s\nWarnings: %s\n' "$failures" "$warnings"
if [ "$failures" -gt 0 ]; then
  printf 'Result: FAIL\n'
  exit 1
fi
printf 'Result: OK (with warnings possible)\n'
exit 0
