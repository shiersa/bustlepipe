# DECISIONS · 决策账

<!-- 只在尾部追加。[未决] 条目 agent 不得擅自裁决：只补「分析」，「裁决」行用户落笔。
     格式见 .ai/rules/01-memory.md。D-1–D-9 植自 .ai/BRIEF.md「未决」（2026-12-08 定稿）。
     本账进公开仓库，不写本机细节。 -->

## D-1 · 推理服务的内存调度和按需启停 [未决]
- 背景：同时挂几个大模型容易超出统一内存预算，出过一次 OOM。第一版 bustlepipe 不管启停，后端不在时返回 503。
- 选项：A 维持现状，手动管 launchd / B bustlepipe 按别名按需启动、按内存预算换出（类似 llama-swap）

## D-2 · 收紧暴露面 [未决]
- 背景：bustlepipe 与各后端都监听 `0.0.0.0`、不鉴权，与现状暴露程度一致。
- 选项：A 维持 / B 后端改为只监听 127.0.0.1，只经 bustlepipe 对外 / C bustlepipe 加共享 token

## D-3 · 跨协议翻译（Anthropic ↔ OpenAI） [未决]
- 背景：第一版只做同协议转发；后端不支持调用方协议时明确报错。
- 判据：出现只支持单一协议的后端，且有调用方需要另一协议时再议。

## D-4 · 响应侧思考字段的统一 [未决]
- 背景：不同后端返回思考内容的字段不同（有的放在单独的 `reasoning` 字段）；第一版原样透传。
- 判据：有调用方因字段不同而出问题时再议。

## D-5 · 配置热重载 [未决]
- 背景：第一版改配置后 `launchctl kickstart -k` 重启生效。

## D-6 · svcboard（本机服务看板）接入 bustlepipe [未决]

## D-7 · 是否发布到 crates.io [未决]
- 背景：名字 2026-12-08 查过未被占用；第一版不发布。

## D-8 · 各后端 `/v1/messages` 的实际行为 [已实测 2026-12-08]
- 背景：后端源码里有 Anthropic 端点，只核实了存在，未测流式、tool_use、count_tokens 的实际表现。
- 分析（2026-12-08，经 bustlepipe 非流式转发实测，两个当前后端都测了）：`/v1/messages` 非流式正常，
  响应是标准 Anthropic 格式，顶层 `model` 为字符串；`?beta=true` 查询串不影响；非流式 tool_use 正常
  （返回 `tool_use` 块，`stop_reason: "tool_use"`）；`count_tokens` 正常，返回 `{"input_tokens": N}`。
  全局开思考的后端在 Anthropic 响应里给出 `{"type":"thinking","thinking":...,"signature":""}` 块（signature 为空串）。
  **流式尚未测**（bustlepipe 第 3 步做完 SSE 后补），故仍为 [待实测]。
- 分析（2026-12-08，流式补测，经 bustlepipe SSE 逐块转发）：两个后端的 `/v1/messages` 流式都正常，
  事件序列为标准 Anthropic 格式（message_start / content_block_start / content_block_delta / message_delta / message_stop），
  model 只出现在 `message_start.message.model`；流式 tool_use 正常（`tool_use` 块 + `input_json_delta`，
  `stop_reason: "tool_use"`）；开思考的后端流式给出 `thinking` 块和 `thinking_delta`，signature 仍为空串。
  后端 SSE 的 JSON 带 `", "` 空格风格，与非流式的紧凑风格不同，bustlepipe 只重写含 model 的行，其余行逐字节透传。
  未测：真实 Claude Code 对空 signature 的反应（留待验收标准 2）。

## D-9 · 全局开了思考的后端能否按请求关闭思考 [待实测]
- 背景：有后端在启动参数里全局开了思考。关不掉就如实透传，不假装能关。
