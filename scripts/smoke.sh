#!/usr/bin/env bash
# bustlepipe 冒烟测试：连「正在运行的 bustlepipe + 真实后端」，手动运行，不进闸门。
#
# 用法：
#   bash scripts/smoke.sh
#   BUSTLEPIPE_URL=http://127.0.0.1:50090 SMOKE_ALIASES="local-main local-think" bash scripts/smoke.sh
#
# 检查项失败（FAIL）时退出码非 0。INFO 行是需要人看的信息（例如思考开关的实际效果），不参与判定。
# 会向真实模型发少量短请求（max_tokens 很小），每个别名十几秒到一分钟。

set -u

URL="${BUSTLEPIPE_URL:-http://127.0.0.1:50090}"
ALIASES="${SMOKE_ALIASES:-local-main local-think}"
FAILS=0

pass() { printf '  \033[32mPASS\033[0m %s\n' "$1"; }
fail() { printf '  \033[31mFAIL\033[0m %s\n' "$1"; FAILS=$((FAILS + 1)); }
info() { printf '  INFO %s\n' "$1"; }

# --noproxy：本机地址不走 shell 里可能设置的 HTTP 代理。
c() { curl -sS --noproxy '*' -m 300 "$@"; }
# openai 请求体 [curl 额外参数...]
openai() { local body=$1; shift; c "$URL/v1/chat/completions" -H 'content-type: application/json' -d "$body" "$@"; }
# anthropic 请求体 [查询串] [curl 额外参数...]
anthropic() {
  local body=$1 query=${2:-}
  shift; [ $# -gt 0 ] && shift
  c "$URL/v1/messages$query" -H 'content-type: application/json' -H 'anthropic-version: 2023-06-01' -d "$body" "$@"
}

# check 描述 实际值 期望值
check() { if [ "$2" = "$3" ]; then pass "$1"; else fail "$1（期望 ${3}，实际 ${2}）"; fi; }

ASK='[{"role":"user","content":"1+1=? 只回答数字"}]'

# 发一个 OpenAI 请求，成功时输出 completion_tokens，失败时输出「HTTP 状态码 + 响应开头」。
tokens_or_error() {
  local r code
  r=$(openai "$1" -w '\n%{http_code}')
  code=$(tail -n1 <<<"$r")
  if [ "$code" = "200" ]; then sed '$d' <<<"$r" | jq -r '.usage.completion_tokens'
  else echo "HTTP ${code}: $(sed '$d' <<<"$r" | head -c 160)"; fi
}

echo "== bustlepipe 在 $URL"
models=$(c "$URL/v1/models") || { echo "连不上 bustlepipe"; exit 1; }
check "/v1/models 第一个是默认别名 local" "$(jq -r '.data[0].id' <<<"$models")" "local"
for a in $ALIASES; do
  check "/v1/models 列出 $a" "$(jq -r --arg a "$a" '[.data[].id] | index($a) != null' <<<"$models")" "true"
  ctx=$(jq -r --arg a "$a" '.data[] | select(.id == $a) | .context_length // "无"' <<<"$models")
  info "$a context_length = $ctx"
done

echo "== 未知别名"
r=$(openai '{"model":"bustlepipe-smoke-no-such-alias","messages":[]}' -w '\n%{http_code}')
check "OpenAI 404" "$(tail -n1 <<<"$r")" "404"
check "OpenAI 错误码" "$(sed '$d' <<<"$r" | jq -r '.error.code')" "model_not_found"
r=$(anthropic '{"model":"bustlepipe-smoke-no-such-alias","max_tokens":1,"messages":[]}' '' -w '\n%{http_code}')
check "Anthropic 404" "$(tail -n1 <<<"$r")" "404"
check "Anthropic 错误类型" "$(sed '$d' <<<"$r" | jq -r '.error.type')" "not_found_error"

for a in $ALIASES; do
  echo "== 别名 $a"

  r=$(openai "{\"model\":\"$a\",\"messages\":$ASK,\"max_tokens\":400}")
  check "OpenAI 非流式 model 字段" "$(jq -r '.model' <<<"$r")" "$a"
  info "OpenAI 回答：$(jq -c '.choices[0].message.content' <<<"$r")"

  s=$(openai "{\"model\":\"$a\",\"stream\":true,\"messages\":$ASK,\"max_tokens\":400}")
  models_in_stream=$(grep '^data: {' <<<"$s" | sed 's/^data: //' | jq -r '.model' | sort -u | tr '\n' ' ')
  check "OpenAI 流式每块 model 都是别名" "$models_in_stream" "$a "
  check "OpenAI 流式以 [DONE] 结束" "$(grep -c '^data: \[DONE\]' <<<"$s")" "1"

  r=$(anthropic "{\"model\":\"$a\",\"max_tokens\":400,\"messages\":$ASK}" '?beta=true')
  check "Anthropic 非流式 model 字段" "$(jq -r '.model' <<<"$r")" "$a"
  info "Anthropic 默认（不指定思考）内容块：$(jq -c '[.content[].type]' <<<"$r")"

  s=$(anthropic "{\"model\":\"$a\",\"stream\":true,\"max_tokens\":400,\"messages\":$ASK}" '?beta=true')
  check "Anthropic 流式 message_start.model" \
    "$(grep '^data: ' <<<"$s" | sed 's/^data: //' | jq -r 'select(.type == "message_start") | .message.model')" "$a"
  check "Anthropic 流式有 message_stop" "$(grep -c '"message_stop"' <<<"$s")" "1"

  r=$(c "$URL/v1/messages/count_tokens?beta=true" -H 'content-type: application/json' \
        -d "{\"model\":\"$a\",\"messages\":$ASK}")
  check "count_tokens 返回整数" "$(jq -r '.input_tokens | type' <<<"$r")" "number"

  r=$(anthropic "{\"model\":\"$a\",\"max_tokens\":400,\"tools\":[{\"name\":\"get_weather\",\"description\":\"Get weather for a city\",\"input_schema\":{\"type\":\"object\",\"properties\":{\"city\":{\"type\":\"string\"}},\"required\":[\"city\"]}}],\"messages\":[{\"role\":\"user\",\"content\":\"What's the weather in Paris? Use the tool.\"}]}")
  stop=$(jq -r '.stop_reason' <<<"$r")
  if [ "$stop" = "tool_use" ]; then pass "Anthropic tool_use"; else info "Anthropic tool_use：模型没调用工具（stop_reason=${stop}），需人工判断"; fi

  # reasoning_effort 的常见取值都不应让后端报错（DECISIONS D-12：bustlepipe 按对照表改写或退化成开/关）。
  bad=""
  for e in none minimal low medium high xhigh off; do
    r=$(tokens_or_error "{\"model\":\"$a\",\"messages\":$ASK,\"max_tokens\":400,\"reasoning_effort\":\"$e\"}")
    case "$r" in HTTP*) bad="$bad $e(${r%%:*})" ;; esac
  done
  check "reasoning_effort 常见取值都不报错" "${bad:-无}" "无"

  # 思考开关：效果只能人看（见 BRIEF「无法自动验证的部分」）。
  # 用 enable_thinking 而不是 reasoning_effort：后者的可选值因模型而异（见 DECISIONS D-12）。
  on=$(tokens_or_error "{\"model\":\"$a\",\"messages\":$ASK,\"max_tokens\":400,\"enable_thinking\":true}")
  off=$(tokens_or_error "{\"model\":\"$a\",\"messages\":$ASK,\"max_tokens\":400,\"enable_thinking\":false}")
  info "思考开 / 关的输出 token 数：${on} / ${off}（开应明显多于关）"
done

echo
if [ "$FAILS" -eq 0 ]; then echo "全部通过"; else echo "$FAILS 项失败"; exit 1; fi
