#!/usr/bin/env bash
# bustlepipe 日志轮转：日志超过阈值时，复制到 .1（旧的依次后移 .1→.2→…），再把原文件截断为空。
# 由 launchd 定时调用（见 deploy/bustlepipe-logrotate.plist.template，install-launchd.sh 一并安装），也可手动运行。
#
# 用法：bash scripts/rotate-log.sh [日志路径]      默认 ~/Library/Logs/bustlepipe/bustlepipe.log
#   BUSTLEPIPE_LOG_MAX_BYTES  超过多少字节才轮转，默认 10485760（10 MB）
#   BUSTLEPIPE_LOG_KEEP       保留几份旧日志，默认 5
#
# 为什么「复制 + 截断」而不是改名：日志是 launchd 打开后交给 bustlepipe 的 stdout/stderr，
# 改名后进程仍写着被改名的那个文件；launchd 以追加模式（O_APPEND）打开它，所以截断后新写入
# 会从文件开头接着写，不会留下空洞。代价：复制和截断之间那一瞬写入的行会丢失（访问日志可接受）。

set -euo pipefail

LOG="${1:-$HOME/Library/Logs/bustlepipe/bustlepipe.log}"
MAX_BYTES="${BUSTLEPIPE_LOG_MAX_BYTES:-10485760}"
KEEP="${BUSTLEPIPE_LOG_KEEP:-5}"

[ -f "$LOG" ] || exit 0
size=$(stat -f %z "$LOG")
[ "$size" -ge "$MAX_BYTES" ] || exit 0

# 从最旧的开始后移，超出 KEEP 的那份被覆盖掉。
rm -f "$LOG.$KEEP"
for ((i = KEEP - 1; i >= 1; i--)); do
  if [ -f "$LOG.$i" ]; then
    mv "$LOG.$i" "$LOG.$((i + 1))"
  fi
done
cp -p "$LOG" "$LOG.1"
: > "$LOG"
echo "$(date '+%Y-%m-%d %H:%M:%S') 已轮转 ${LOG}（${size} 字节）"
