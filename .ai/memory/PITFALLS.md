# PITFALLS · 坑账

<!-- 只在尾部追加，不改历史。格式见 .ai/rules/01-memory.md。本账进公开仓库，不写本机细节。 -->

## 2026-12-08 · proxy | axum 默认只收 2 MB 请求体，超了直接 413
- 根因：axum 的 `Bytes` 等提取器默认带 2 MB 上限。长上下文、带图片的请求很容易超；
  测试里 mock 后端也是 axum，同样被这条限制挡住，表现成「bustlepipe 返回了非 JSON 的 413」。
- 对策：bustlepipe 路由上加 `DefaultBodyLimit::max(256 MB)`；测试 mock 用 `DefaultBodyLimit::disable()`。
  `tests/proxy.rs` 有 3 MB 请求体的测试，并做过反向验证（去掉上限设置后该测试会失败）。
- 复发：首次
