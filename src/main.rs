use bustlepipe::config::{self, Config};
use bustlepipe::log;
use bustlepipe::server;
use std::process::ExitCode;

/// `#[tokio::main]` 宏把 `async fn main` 改写成：先建一个 tokio 多线程运行时，
/// 再在里面跑这个 async 函数。Rust 标准库本身不带异步运行时，所以需要它。
///
/// 返回 `ExitCode` 而不是 panic：出错时打印一行人能读懂的原因，进程以非零码退出，
/// launchd 的日志里看得到。
#[tokio::main]
async fn main() -> ExitCode {
    let Some(path) = config::default_path() else {
        eprintln!("bustlepipe: 没有 HOME 环境变量，找不到配置文件");
        return ExitCode::FAILURE;
    };

    let config = match Config::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("bustlepipe: 配置 {}：{e}", path.display());
            return ExitCode::FAILURE;
        }
    };

    // `.await` 交出控制权，直到端口绑定完成。
    let listener = match tokio::net::TcpListener::bind(&config.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("bustlepipe: 监听 {} 失败：{e}", config.listen);
            return ExitCode::FAILURE;
        }
    };
    log::info(&format!(
        "bustlepipe {} 监听 {}，配置 {}，别名 {:?}",
        env!("CARGO_PKG_VERSION"),
        config.listen,
        path.display(),
        config.alias_names()
    ));

    // AppState::new 把 Config 放进 Arc、建好 HTTP 客户端；从这里起配置只读共享。
    let app = server::app(server::AppState::new(config));
    if let Err(e) = axum::serve(listener, app).await {
        log::info(&format!("bustlepipe 服务异常退出：{e}"));
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
