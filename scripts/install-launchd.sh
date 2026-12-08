#!/usr/bin/env bash
# 把 bustlepipe 装成 launchd 用户代理（登录时启动、崩溃自动拉起）。可重复运行：已装过的会先卸载再装。
#
# 用法：bash scripts/install-launchd.sh
#   BUSTLEPIPE_LABEL  launchd 标签，默认 com.shiersa.bustlepipe
#
# 做的事：cargo build --release → bustlepipe check 校验配置 → 渲染 deploy/bustlepipe.plist.template 到 ~/Library/LaunchAgents/
#        → bootout 旧服务（若有）→ bootstrap 新服务 → 等端口起来。
# 卸载：launchctl bootout gui/$(id -u)/<标签> && rm ~/Library/LaunchAgents/<标签>.plist
#
# 前提：~/.config/bustlepipe/config.toml 已存在（模板见 config.example.toml）。

set -euo pipefail

LABEL="${BUSTLEPIPE_LABEL:-com.shiersa.bustlepipe}"
REPO="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$REPO/target/release/bustlepipe"
LOG_DIR="$HOME/Library/Logs/bustlepipe"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
CONFIG="$HOME/.config/bustlepipe/config.toml"
DOMAIN="gui/$(id -u)"

[ -f "$CONFIG" ] || { echo "缺少配置文件 $CONFIG（可从 config.example.toml 复制后修改）"; exit 1; }

echo "== 构建 release"
(cd "$REPO" && cargo build --release)

echo "== 校验配置"
"$BIN" check --config "$CONFIG"

echo "== 渲染 $PLIST"
mkdir -p "$LOG_DIR" "$(dirname "$PLIST")"
sed -e "s|__LABEL__|$LABEL|g" \
    -e "s|__BIN__|$BIN|g" \
    -e "s|__LOG_DIR__|$LOG_DIR|g" \
    -e "s|__HOME__|$HOME|g" \
    "$REPO/deploy/bustlepipe.plist.template" > "$PLIST"
plutil -lint "$PLIST"

echo "== 重新加载 $LABEL"
# 没装过时 bootout 会报错，忽略即可。
launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
launchctl bootstrap "$DOMAIN" "$PLIST"

# 从配置里读监听端口（读不到就用默认 50090），等它起来。
PORT=$(sed -nE 's/^[[:space:]]*listen[[:space:]]*=[[:space:]]*"[^"]*:([0-9]+)".*/\1/p' "$CONFIG" | head -n1)
PORT="${PORT:-50090}"
for _ in $(seq 1 50); do
  if curl -s --noproxy '*' -m 1 "http://127.0.0.1:$PORT/v1/models" >/dev/null; then
    echo "== 已在端口 $PORT 上运行"
    launchctl print "$DOMAIN/$LABEL" | grep -E '^\s*(state|pid) =' || true
    echo "日志：$LOG_DIR/bustlepipe.log"
    exit 0
  fi
  sleep 0.2
done
echo "端口 $PORT 没有起来，看日志：$LOG_DIR/bustlepipe.log"
tail -n 20 "$LOG_DIR/bustlepipe.log" 2>/dev/null || true
exit 1
