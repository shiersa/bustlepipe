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

## D-6 · svcboard（本机服务看板）接入 bustlepipe [已裁决 2026-12-08]
- 分析（2026-12-08）：svcboard 按端口段自动发现服务，bustlepipe 已在扫描范围内；它探测 `/v1/models` 能拿到别名，
  所以接入只需改 svcboard 一侧，bustlepipe 不用新增端点。
- 裁决：用户 2026-12-08 要求做。做法：只改 svcboard（本机工具，不在本仓库）——bustlepipe 行显示全部别名及指向
  （读 `bustlepipe check` 的摘要）和访问日志近一小时统计（总数、按别名、4xx/5xx、流中断、最近一条）；
  后端行标注被哪些别名指向。bustlepipe 本身不改。
- 复议条件：看板需要日志里没有的信息（例如实时在途请求数），那时再考虑给 bustlepipe 加状态端点，另开条目。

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
- 分析（2026-12-08，补）：用户用真实 Claude Code 经 bustlepipe 连两个别名各做了一次带工具调用的对话（读文件、列目录），均正常完成；
  开思考的别名在 Claude Code 里正常显示思考过程，**空 signature 的 thinking 块没有引起报错**。同次会话发现的结构化输出问题见 D-13。

## D-9 · 全局开了思考的后端能否按请求关闭思考 [已实测 2026-12-08]
- 背景：有后端在启动参数里全局开了思考。关不掉就如实透传，不假装能关。
- 分析（2026-12-08，直连两个当前 mlx-vlm 后端实测 + 读源码）：**能关**。源码里思考开关的优先级是
  请求的 `enable_thinking`（布尔）> 请求的 `reasoning` / `reasoning_effort`（`none`/`off`/`disabled`/`false`/`0` 视为关，其他值视为开）
  > 服务端启动参数；Anthropic 端点把 `thinking.type` 映射成 `enable_thinking`（`enabled`/`adaptive` 开，`disabled` 关），
  `budget_tokens` 映射成 `thinking_budget`。两个版本这段逻辑相同。
  实测（全局开思考的后端）：不指定 → 思考，35 个输出 token；`enable_thinking:false`、`reasoning_effort:"none"`、
  Anthropic `thinking:{"type":"disabled"}` 三种写法都关掉了思考（2 个 token，无 reasoning / thinking 块）。
  另一个后端（启动未开思考）不指定时不思考；`reasoning_effort:"high"`、`enable_thinking:true`、
  Anthropic `thinking:{"type":"enabled"}` 都能打开。
  结论：当前两个后端都原生认调用方的统一写法（OpenAI `reasoning_effort`、Anthropic `thinking`），开关两个方向都按请求生效。

## D-10 · 请求改写的形态：思考默认值、采样补缺省、思考写法改写 [已裁决 2026-12-08]
- 背景：D-9 实测表明当前两个后端都原生认调用方的统一写法，且开关两个方向都按请求生效；
  不给采样参数时后端已按模型推荐值采样（见 PITFALLS 2026-12-08 backend 条）。
- 选项：
  1. 思考默认值：A 调用方没表达偏好时按别名显式注入 `enable_thinking` / B 不注入，交给后端默认
  2. 采样补缺省：A 按模型推荐值显式补 / B 真实配置先不填
  3. 思考写法改写：A 只原样透传，遇到写法不同的后端再按实测加改写方式 / B 现在就加 `enable_thinking` 改写
- 裁决：用户 2026-12-08 选 1A、2A、3A。理由：别名含义写在 bustlepipe 配置里，换模型时不随后端默认值漂移；
  不按猜测实现没测过的后端写法。
- 实现：别名配置 `thinking_default`（布尔，可省）、`drop_fields`、`[aliases.<名>.sampling]`。
  「调用方表达了思考偏好」= 请求含 `enable_thinking` / `reasoning_effort` / `reasoning` / `thinking` /
  `chat_template_kwargs.enable_thinking` 任一。
- 复议条件：接入思考写法不同的后端（例如只认 `chat_template_kwargs` 的后端），或调用方需要别的思考字段语义。

## D-11 · 采样参数要不要按「是否思考」分两组 [未决]
- 背景：D-10 的实现里每个别名只有一组 `sampling`。有些模型对「思考」和「不思考」两种模式推荐不同的采样参数
  （例如 Qwen3 系列模型卡给过两组推荐值；具体数值以各模型卡为准，未逐一核实）。别名换成这类模型后，
  一组 `sampling` 只能照顾一种模式。当前两个后端的模型各只给一组推荐值，暂无影响。
- 选项：A 维持一组；需要时由调用方自己传采样参数 / B 增加 `[aliases.<名>.sampling_thinking]`：
  bustlepipe 能确定这次请求要思考时（调用方显式开启，或注入的默认值为开），用它覆盖 `sampling` 里的同名键
- 判据：真的要把别名换成「两种模式推荐值不同」的模型时再定。
- 分析（2026-12-08）：B 的难点是「能否确定这次要思考」：调用方写 `reasoning_effort:"low"` 之类时，
  后端视为开启（D-9 源码分析），bustlepipe 需复刻这套判断；判断与后端不一致时会补错参数。
  A 不增加复杂度，代价是换模型后默认采样只对一种模式最优。

## D-12 · `reasoning_effort` 的取值因模型而异：要不要按别名改写 [已裁决 2026-12-08]
- 背景：D-10 的 3A（「思考写法原样透传」）基于「两个后端都原生认调用方的统一写法」。2026-12-08 冒烟时发现这只对一半：
  开/关的**写法**两边都认，但 `reasoning_effort` 的**取值集合**由各模型聊天模板决定，当前一个是 `xhigh/high/low/off`，
  另一个是 `xhigh/medium/low`；传模板不认的值，后端直接 500（见 PITFALLS 同日 backend 条）。
  Anthropic `thinking` 写法不经过 `reasoning_effort`，不受影响（Claude Code 走这条）；受影响的是用 OpenAI `reasoning_effort` 的调用方。
  这正是 BRIEF「思考开关：调用方的统一写法改写成后端的写法」要吸收的差异，属于 D-10 的复议条件。
- 选项：
  A 按别名配置取值映射，例如 `reasoning_effort_map = { none = "off", medium = "high" }`，
    请求里的值在表里就换，不在表里原样透传；`none` 这类「关」的值也可映射成 `enable_thinking = false`。
  B 一律把 `reasoning_effort` 换成 `enable_thinking` 布尔值（关的值 → false，其余 → true），删掉原字段；
    不再 500，但调用方的强度档位丢失，模型都按各自默认强度思考。
  C 维持透传，在文档里列出每个别名可用的值，由调用方自己适配（与「换模型时调用方不改」冲突）。
- 判据：调用方是否需要区分思考强度档位；以及换模型时愿不愿意为每个模型维护一张取值表。
- 分析（2026-12-08）：A 保留档位但要求每换一个模型就对照模板更新映射表，漏配时仍会 500；
  B 实现最简单、换模型不用改表，代价是档位失效；也可以 A+B 组合：表里有的按表换，表里没有的退化成 B。
  当前已知的调用方里，Claude Code 走 Anthropic `thinking`，不受影响；其他 OpenAI 调用方是否会发 `reasoning_effort` 未核实。
- 裁决：用户 2026-12-08 选 A+B：按别名配取值对照表，表里有的值按表换，表里没有的退化成 `enable_thinking` 开/关。
  理由（用户原话大意）：换模型时更新对照表是正常操作，这种差异总要有一个地方维护；不在 bustlepipe 维护就只能在调用方维护，项目就没有意义了。
- 复议条件：出现不认 `enable_thinking` 的后端（退化路径失效），或调用方需要的档位无法用对照表表达。

## D-13 · 开了投机解码的后端不支持结构化输出：bustlepipe 要不要处理 [已裁决 2026-12-08]
- 背景：见 PITFALLS 2026-12-08 backend「投机解码 + 结构化输出」条。Claude Code 的主对话不受影响，
  但它的非流式结构化输出请求（`output_config.format`）在该别名上必然 500，Claude Code 会退避重试十来次后放弃；
  对应的后台功能拿不到结果，会话里的总耗时也被拉长。这是后端能力差异，属于 bustlepipe 要吸收的那类差异，但不在 BRIEF 已列的改写项里。
- 选项：
  A 维持透传：不改，接受该别名上这类请求失败、重试。
  B 按别名剔除嵌套字段：`drop_fields` 支持 `output_config.format` 这样的点分路径（同理可剔 OpenAI 的 `response_format`），
    该别名配上它；后端不再 500，但模型输出普通文本，调用方若要解析 JSON 可能失败（失败方式从「500 重试」变成「解析失败」）。
  C 后端侧解决：该后端去掉 MTP 草稿模型（变慢），或等后端支持；不属于 bustlepipe 范围，用户的后端决定。
  D 按请求特征把这类请求转到另一个后端：属于跨后端路由，BRIEF 范围外，不推荐。
- 判据：这类请求失败对实际使用的影响有多大（Claude Code 的哪个功能、用户是否在意）；以及「解析失败」是否比「500 重试」更好处理。
- 分析（2026-12-08）：B 改动小（`drop_fields` 支持点分路径），对 Claude Code 至少消除了重试等待；
  代价是剔除后无法保证 JSON，且 bustlepipe 在「替调用方决定忽略其输出格式要求」，与「调用方给了的参数不覆盖」有张力，
  但硬约束 4 明确允许「按配置剔除无效字段」，对这个后端而言该字段确实无效。
- 裁决：用户 2026-12-08 选 B：`drop_fields` 支持点分路径剔除嵌套字段，在开了投机解码的别名上剔除结构化输出要求。
- 复议条件：调用方因拿不到 JSON 而出现明显故障，或后端开始支持投机解码下的结构化输出。

## D-14 · 日志轮转怎么做 [已裁决 2026-12-08]
- 背景：日志由 launchd 重定向到单个文件，原来不轮转（用户迁移时说先不处理）；用户 2026-12-08 要求做。
- 选项：
  A bustlepipe 自己打开日志文件、按大小轮转（要改 Rust 代码，进程内多一套文件管理；launchd 的 stdout 仍要另指一处收 panic）。
  B 系统 newsyslog：配置放 `/etc/newsyslog.d/` 要 root；默认改名轮转，进程会继续写旧文件，需另配信号，bustlepipe 不处理信号。
  C launchd 定时任务跑脚本「超过阈值就复制 + 截断」：不改代码、不要 root；复制与截断之间写入的行会丢。
- 分析（2026-12-08）：实测 launchd 以 O_APPEND 打开日志（见 PITFALLS 同日 deploy 条），C 可行且最简单。
- 裁决：用户要求做轮转，方案未指定，agent 按「不改代码、不要 root」选 C：`scripts/rotate-log.sh`
  （默认超过 10 MB 轮转、保留 5 份），`deploy/bustlepipe-logrotate.plist.template` 每小时跑一次，`install-launchd.sh` 一并安装。
- 复议条件：丢行成为问题（例如要靠日志做计费或审计），或日志量大到每小时检查不够及时。
