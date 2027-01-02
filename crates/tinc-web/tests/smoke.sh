#!/usr/bin/env bash
# tinc-web 最小端到端冒烟脚本（仅依赖 curl + 已编译好的 tinc-web 二进制）：
# 1) 验证无密码绑定 0.0.0.0 被安全门禁拒绝；
# 2) 启动带 --base-path /tinc 的回环网关，校验 308 跳转、/api/me、/api/themes、/app.js 与安全头。

set -euo pipefail

BIN="${1:-target/debug/tinc-web}"
PORT="${TINC_WEB_SMOKE_PORT:-17501}"
CFG="$(mktemp /tmp/tinc-web-smoke-XXXXXX.json)"
LOG="$(mktemp /tmp/tinc-web-smoke-XXXXXX.log)"
PID=""

cleanup() {
  if [[ -n "$PID" ]]; then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
  fi
  rm -f "$CFG" "$LOG"
}
trap cleanup EXIT

if [[ ! -x "$BIN" ]]; then
  echo "error: executable not found: $BIN" >&2
  exit 1
fi

# 1. 安全门禁：未设密码绑定非回环地址必须失败
if "$BIN" --config "$CFG" --listen "0.0.0.0:$PORT" >/dev/null 2>&1; then
  echo "FAIL: passwordless non-loopback bind should have been rejected" >&2
  exit 1
fi
echo "PASS: non-loopback passwordless bind rejected"

# 2. 启动带 --base-path 的回环免密网关
"$BIN" --config "$CFG" --mode bridge --listen "127.0.0.1:$PORT" --base-path /tinc >"$LOG" 2>&1 &
PID=$!

for _ in $(seq 1 40); do
  if curl -fsS "http://127.0.0.1:$PORT/tinc/api/me" >/dev/null 2>&1; then
    break
  fi
  sleep 0.1
done

# 3. 校验无末尾斜杠 308 跳转
CODE="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/tinc")"
if [[ "$CODE" != "308" ]]; then
  echo "FAIL: expected 308 on /tinc, got $CODE" >&2
  exit 1
fi
echo "PASS: /tinc -> 308 redirect"

# 4. 校验 /api/me 与 /api/themes
ME="$(curl -fsS "http://127.0.0.1:$PORT/tinc/api/me")"
[[ "$ME" == *'"authenticated":true'* ]] || { echo "FAIL: unexpected /api/me: $ME" >&2; exit 1; }
THEMES="$(curl -fsS "http://127.0.0.1:$PORT/tinc/api/themes")"
[[ "$THEMES" == *'"winc-night"'* && "$THEMES" == *'"veil-snow"'* ]] || { echo "FAIL: unexpected /api/themes" >&2; exit 1; }
echo "PASS: /api/me and /api/themes verified"

# 5. 校验安全响应头与重写后的 HTML
HEADERS="$(curl -fsSI "http://127.0.0.1:$PORT/tinc/")"
echo "$HEADERS" | grep -qi "content-security-policy:" || { echo "FAIL: missing CSP header" >&2; exit 1; }
echo "$HEADERS" | grep -qi "x-content-type-options: nosniff" || { echo "FAIL: missing nosniff header" >&2; exit 1; }
HTML="$(curl -fsS "http://127.0.0.1:$PORT/tinc/")"
[[ "$HTML" == *'content="/tinc"'* && "$HTML" == *'/tinc/app.js'* ]] || { echo "FAIL: base_path rewrite failed" >&2; exit 1; }
echo "PASS: CSP headers and base_path HTML rewrite verified"
