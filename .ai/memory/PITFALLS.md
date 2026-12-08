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
