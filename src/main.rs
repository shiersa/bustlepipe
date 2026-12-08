use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bustlepipe::cli::{self, Command};
use bustlepipe::config::{self, Config};
use bustlepipe::log;
use bustlepipe::server;

/// `#[tokio::main]` 宏把 `async fn main` 改写成：先建一个 tokio 多线程运行时，
/// 再在里面跑这个 async 函数。Rust 标准库本身不带异步运行时，所以需要它。
///
/// 返回 `ExitCode` 而不是 panic：出错时打印一行人能读懂的原因，进程以非零码退出，
/// launchd 的日志里看得到。
#[tokio::main]
async fn main() -> ExitCode {
    // `skip(1)` 跳过程序名本身。
    let cli = match cli::parse(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(msg) => {
            eprintln!("bustlepipe: {msg}\n\n{}", cli::USAGE);
            return ExitCode::from(2); // 2 是命令行用法错误的惯例退出码
        }
    };

    match cli.command {
        Command::Help => {
            println!("{}", cli::USAGE);
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("bustlepipe {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Command::Serve | Command::Check => {}
    }

    // `--config` 优先，否则用默认路径。`or_else` 只在前者为 None 时才去算默认路径。
    let Some(path): Option<PathBuf> = cli.config.or_else(config::default_path) else {
        eprintln!("bustlepipe: 没有 HOME 环境变量，找不到默认配置文件；可用 --config 指定");
        return ExitCode::FAILURE;
    };

    let config = match Config::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("bustlepipe: 配置 {}：{e}", path.display());
            return ExitCode::FAILURE;
        }
    };

    if cli.command == Command::Check {
        print_check_summary(&path, &config);
        return ExitCode::SUCCESS;
    }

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

/// `check` 子命令：配置有效时打印一份摘要，方便确认改动生效了什么。
/// 只校验配置本身，不连后端（后端在不在由冒烟测试检查）。
fn print_check_summary(path: &Path, config: &Config) {
    println!("配置有效：{}", path.display());
    println!("监听 {}", config.listen);
    for name in config.alias_names() {
        // alias_names() 里的名字都能解析到，这里的 else 分支不会走到。
        let Some(r) = config.resolve(name) else {
            continue;
        };
        let protocols: Vec<&str> = r.backend.protocols.iter().map(|p| p.name()).collect();
        let pointer = if name == r.alias_name {
            String::new()
        } else {
            format!("（= {}）", r.alias_name)
        };
        println!(
            "  {name}{pointer} → {} {} [{}] model={}",
            r.backend_name,
            r.backend.base_url,
            protocols.join(", "),
            r.alias.model
        );
    }
}
