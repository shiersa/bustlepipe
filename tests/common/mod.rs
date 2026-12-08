//! 集成测试共用的辅助函数。
//!
//! `tests/` 下每个 .rs 文件都会被编译成独立的测试程序；放在 `tests/common/mod.rs`
//! 里的代码不会被当成测试程序，而是由各测试文件用 `mod common;` 引入。

use std::sync::Arc;

use bustlepipe::config::Config;
use bustlepipe::server;

/// 在 127.0.0.1 的随机空闲端口上起一个 bustlepipe，返回它的基础 URL。
///
/// 端口写 0 让操作系统分配，测试之间不会抢端口。服务跑在 `tokio::spawn` 出来的
/// 后台任务里，测试函数结束、运行时关闭时它随之结束，不需要手动停。
pub async fn spawn_bustlepipe(config_toml: &str) -> String {
    let config = Config::from_toml_str(config_toml).expect("测试配置应当有效");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = server::app(Arc::new(config));
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}
