//! bustlepipe：本地推理服务前的别名路由代理。
//!
//! 代码分成库（本文件及子模块）和一个很薄的 `main.rs`。这样 `tests/` 下的集成测试
//! 能直接 `use bustlepipe::...` 起一个真实的服务来测。

pub mod cli;
pub mod config;
pub mod errors;
pub mod log;
pub mod proxy;
pub mod rewrite;
pub mod server;
pub mod sse;
pub mod stats;
pub mod status;
