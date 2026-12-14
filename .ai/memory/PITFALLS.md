# PITFALLS · 坑账

<!-- 只在尾部追加，不改历史。格式见 .ai/rules/01-memory.md。本账进公开仓库，不写本机细节。 -->

## 2026-12-08 · proxy | axum 默认只收 2 MB 请求体，超了直接 413
- 根因：axum 的 `Bytes` 等提取器默认带 2 MB 上限。长上下文、带图片的请求很容易超；
  测试里 mock 后端也是 axum，同样被这条限制挡住，表现成「bustlepipe 返回了非 JSON 的 413」。
- 对策：bustlepipe 路由上加 `DefaultBodyLimit::max(256 MB)`；测试 mock 用 `DefaultBodyLimit::disable()`。
  `tests/proxy.rs` 有 3 MB 请求体的测试，并做过反向验证（去掉上限设置后该测试会失败）。
- 复发：首次

## 2026-12-08 · stream | 流式测试的超时保护没包住 send()，被测代码错了时测试卡死而不是失败
- 根因：`reqwest` 的 `send().await` 要等到响应头才返回。被测代码若缓冲整个响应，连响应头都不会发出，
  而测试的超时保护只包了「读响应体」那一段，于是测试卡死在 send() 上。这是反向验证时发现的。
- 对策：`tests/stream.rs` 的 `start_stream` 把 send() 也放进 `tokio::time::timeout(GUARD, ..)`。
  写「证明不缓冲 / 证明能取消」的测试时，每个可能永远等下去的 await 都要有超时保护；超时只是防卡死，不参与判定通过。
- 复发：首次

## 2026-12-08 · backend | mlx-vlm 不给 seed 时输出固定，看起来像「采样参数没生效」
- 现象：同一请求连发 3 次，即使显式给了 `temperature=1.0`，输出也逐字相同。
- 根因：后端不给 `seed` 时用了固定随机状态。采样本身是生效的：换 `seed` 输出就变，`temperature=0.0` 的结果也与默认不同。
  另外，不给采样参数与显式给模型推荐值（1.0 / 0.95 / 20）的输出一致，说明当前后端已按模型的 generation_config 取默认值。
- 对策：验证采样相关行为时要带不同的 `seed` 来对比，不能靠「多发几次看变不变」。这是后端行为，bustlepipe 不处理。
- 复发：首次

## 2026-12-08 · backend | `reasoning_effort` 的可选值因模型而异，传了模板不认的值后端直接 500
- 现象：冒烟脚本里一个别名传 `reasoning_effort:"high"`、另一个传 `"none"`，后端 0.03s 内返回 500，
  `{"detail":"... Unexpected reasoning effort ..."}`。
- 根因：取值校验在**模型的聊天模板**里，不在 mlx-vlm 里。当前一个模型模板只认 `xhigh/high/low/off`，
  另一个只认 `xhigh/medium/low`。mlx-vlm 只把 `none/off/disabled/false/0` 当作「关」并不把它传给模板（所以 `none` 在后者上反而能用），
  其余值原样塞给模板。D-9 实测时恰好只用了各自认得的值，没暴露出来。
- 对策：裁决见 DECISIONS D-12。冒烟脚本的思考开关检查改用 `enable_thinking` 布尔值；
  非 200 时打印状态码和错误信息，不再显示成 `null`。
- 复发：首次

## 2026-12-08 · backend | 开了投机解码（MTP drafter）的后端遇到结构化输出直接 500，Claude Code 会反复重试
- 现象：Claude Code 经 bustlepipe 连开思考的别名，主对话（流式）正常，但日志里有 10 次 0.02–0.04s 的 500，
  均为非流式 `/v1/messages`；Claude Code 按 0.5/1/2/4/8/16s 退避重试。另一个别名同样使用无此现象。
- 根因：后端 Anthropic 端点把请求的 `output_config.format`（`type: json_schema`）转成 `response_format`，
  而该后端启动时挂了 MTP 草稿模型做投机解码，二者不兼容：`ValueError: Structured response_format is not supported with speculative decoding.`
  没开投机解码的后端同样请求返回 200 和合法 JSON。去掉 `output_config` 后能 200，但输出是普通文本而非 JSON。
  Claude Code 哪个功能发的这些请求未核实（推测是会话标题之类的后台辅助请求）。
- 对策：见 DECISIONS D-13。排查后端 500 时直接看后端自己的 stderr 日志（路径见 .ai/local-env.md），bustlepipe 日志不记内容。
- 复发：首次

## 2026-12-08 · deploy | bash 字符串里 `$变量` 紧跟全角标点时报 unbound variable
- 现象：`echo "已轮转 $LOG（$size 字节）"` 在 `set -u` 下报 `LOG�: unbound variable`；同样的写法也潜伏在 `install-launchd.sh`
  「缺少配置文件」那条提示里（只在配置缺失时才触发，平时测不到）。
- 根因：bash 在 UTF-8 locale 下把全角字符的字节当成变量名的一部分，`$LOG（` 被解析成一个不存在的变量。
- 对策：脚本里变量后面紧跟非 ASCII 字符时一律写 `${变量}`。可以用 `grep -rnE '\$[A-Za-z_][A-Za-z0-9_]*[^\x00-\x7F]' scripts/` 扫一遍。
- 复发：同根因第 2 次（第 1 次是写 `scripts/smoke.sh` 时，当时修了但没记账）。按账本规则提议写进内核（CLAUDE.md §五），待用户确认。

## 2026-12-08 · deploy | launchd 以追加模式打开 StandardOutPath，日志可以「复制 + 截断」轮转
- 现象：需要给 launchd 托管的 bustlepipe 日志做轮转，但日志文件由 launchd 打开后交给进程当 stdout/stderr，进程自己不知道文件名。
- 根因：改名轮转（newsyslog 默认做法）后进程仍写旧文件；只有 O_APPEND 打开的文件截断后才不会在原偏移处留下空洞（一串 NUL）。
- 对策：实测 2026-12-08：截断后下一行从字节 0 开始写、无 NUL，说明 launchd 用 O_APPEND 打开；于是用 `scripts/rotate-log.sh` 复制 + 截断，
  由 launchd 定时任务每小时跑一次（见 DECISIONS D-14）。复制与截断之间的写入会丢，访问日志可接受。
- 复发：首次

## 2026-12-14 · backend | 后端的 `/v1/models` 列出的不一定是已加载的模型
- 根因：有的推理服务把本机缓存目录里的模型也列进 `/v1/models`，所以列表里会出现从没加载过的模型。
- 对策：状态接口把它原样放在 `models` 里，命令行标成「模型列表」而不是「已加载」；
  判断后端是否可用只看探测有没有 HTTP 响应，不看列表内容。
- 复发：首次

## 2026-12-14 · status | reqwest 错误的 `to_string()` 只有最外层，看不出真正原因
- 根因：`reqwest::Error` 是多层包装，`Display` 只输出「error sending request for url (...)」，
  `Connection refused` 这类原因在 `source()` 链的最里层。
- 对策：`status::root_cause` 沿 `source()` 走到最里层再取说明。给人看的错误信息要用最里层的原因。
- 复发：首次
