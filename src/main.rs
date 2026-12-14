use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use bustlepipe::cli::{self, Command};
use bustlepipe::config::{self, Config};
use bustlepipe::log;
use bustlepipe::server;
use bustlepipe::status;

/// `status --watch` 的刷新间隔。
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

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
        Command::Serve | Command::Check | Command::Status { .. } => {}
    }

    // `--config` 优先，否则用默认路径。`or_else` 只在前者为 None 时才去算默认路径。
    let Some(path): Option<PathBuf> = cli.config.or_else(config::default_path) else {
        eprintln!("bustlepipe: 没有 HOME 环境变量，找不到默认配置文件；可用 --config 指定");
        return ExitCode::FAILURE;
    };

    // `mut`：下面 `--port` 可能要改它的监听地址。
    let mut config = match Config::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("bustlepipe: 配置 {}：{e}", path.display());
            return ExitCode::FAILURE;
        }
    };

    // `--port` 覆盖配置里的端口。放在所有子命令之前：启动、check、status 看到的是同一个地址。
    if let Some(port) = cli.port {
        config.listen = config::with_port(&config.listen, port);
    }

    if cli.command == Command::Check {
        print_check_summary(&path, &config);
        return ExitCode::SUCCESS;
    }

    // `if let` 把枚举成员里带的两个开关解构出来。
    if let Command::Status { watch, json } = cli.command {
        return run_status(&config, watch, json).await;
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

/// `status` 子命令：向正在运行的 bustlepipe 要状态并打印。
///
/// 它只是个 HTTP 客户端：从配置里读出监听地址，去问那个进程的 `/status`。
/// 请求统计、正在处理的请求数只存在于那个进程的内存里，本进程自己算不出来。
async fn run_status(config: &Config, watch: bool, json: bool) -> ExitCode {
    let base_url = status::local_base_url(&config.listen);
    let client = reqwest::Client::builder()
        // 连的是本机，不走环境变量里的代理（理由同 server::AppState::new）。
        .no_proxy()
        .build()
        .expect("building the HTTP client should not fail");
    loop {
        let result = status::fetch(&client, &base_url).await;
        if watch {
            // ANSI 控制序列：`\x1b[2J` 清屏，`\x1b[H` 把光标移回左上角。
            print!("\x1b[2J\x1b[H");
        }
        match result {
            Ok(report) if json => {
                let text = serde_json::to_string_pretty(&report)
                    .expect("serializing the status report cannot fail");
                println!("{text}");
            }
            Ok(report) => print!("{}", status::render(&report)),
            Err(msg) => {
                eprintln!("bustlepipe: {msg}");
                // 单次查看时失败就以非零码退出；--watch 时留着继续刷，服务起来后自然恢复。
                if !watch {
                    return ExitCode::FAILURE;
                }
            }
        }
        if !watch {
            return ExitCode::SUCCESS;
        }
        // `tokio::time::sleep` 是异步的等待：让出线程而不是阻塞它。Ctrl-C 结束进程。
        tokio::time::sleep(WATCH_INTERVAL).await;
    }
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
