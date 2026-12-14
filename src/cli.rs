//! 命令行参数。形态很小，手写解析，不引入参数解析库。
//!
//! ```text
//! bustlepipe [--config <路径>]          启动服务
//! bustlepipe check [--config <路径>]    只校验配置，不启动服务
//! bustlepipe status [--config <路径>] [--watch | --json]
//!                                       查看正在运行的 bustlepipe 的状态
//! bustlepipe --help | --version
//! ```
//!
//! 不传 `--config` 时用 `~/.config/bustlepipe/config.toml`。
//! `--port <端口>` 覆盖配置里 `listen` 的端口部分（地址部分不变），三种用法都认：
//! 启动时用它监听，`check` 用它打印摘要，`status` 用它去找正在运行的实例。

use std::path::PathBuf;

pub const USAGE: &str = "\
用法：
  bustlepipe [--config <路径>]          启动服务
  bustlepipe check [--config <路径>]    只校验配置，不启动服务
  bustlepipe status [--config <路径>] [--watch | --json]
                                        查看正在运行的 bustlepipe 的状态
                                        （--watch 每 2 秒刷新；--json 输出原始 JSON）
  bustlepipe --help | --version

不传 --config 时读 ~/.config/bustlepipe/config.toml。
--port <端口> 可用于以上三种用法：覆盖配置里 listen 的端口（地址不变）。";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve,
    Check,
    /// 枚举的成员可以自带数据：`status` 的两个开关只对它有意义，就放在它里面，
    /// 别的子命令根本没有这两个字段，也就不可能被误用。
    Status {
        watch: bool,
        json: bool,
    },
    Help,
    Version,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Cli {
    pub command: Command,
    /// `None` 表示用默认路径。
    pub config: Option<PathBuf>,
    /// `--port`：覆盖配置里监听地址的端口。`u16` 的取值范围正好是 0–65535，
    /// 解析成这个类型就顺带排除了超范围的数；0 另外拒绝（0 的意思是让系统随机分配）。
    pub port: Option<u16>,
}

/// 解析参数（不含程序名本身）。出错时返回给人看的错误信息。
///
/// 参数类型 `impl IntoIterator<Item = String>`：调用方可以传 `std::env::args().skip(1)`，
/// 测试里也可以直接传一个 `Vec<String>`，不用为测试另写一套。
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Cli, String> {
    let mut command = Command::Serve;
    let mut config = None;
    let mut port = None;
    // `into_iter()` 拿到迭代器；`--config` 需要「再取下一个」，所以用 while let + next() 手动推进。
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                return Ok(Cli {
                    command: Command::Help,
                    config: None,
                    port: None,
                });
            }
            "-V" | "--version" => {
                return Ok(Cli {
                    command: Command::Version,
                    config: None,
                    port: None,
                });
            }
            "check" if command == Command::Serve && config.is_none() => command = Command::Check,
            "status" if command == Command::Serve && config.is_none() => {
                command = Command::Status {
                    watch: false,
                    json: false,
                };
            }
            // `match &mut command`：借用 command 的可变引用来匹配。命中 `Status { watch, .. }` 时，
            // `watch` 是指向枚举内部那个 bool 的 `&mut bool`，`*watch = true` 就地修改它。
            "--watch" | "--json" => match &mut command {
                Command::Status { watch, json } => {
                    if arg == "--watch" {
                        *watch = true;
                    } else {
                        *json = true;
                    }
                    if *watch && *json {
                        return Err("--watch 和 --json 不能同时用".to_string());
                    }
                }
                _ => return Err(format!("`{arg}` 只能跟在 status 后面")),
            },
            "--config" => {
                let Some(path) = args.next() else {
                    return Err("--config 后面要跟配置文件路径".to_string());
                };
                config = Some(PathBuf::from(path));
            }
            // 也接受 `--config=<路径>` 写法。
            other if other.starts_with("--config=") => {
                let path = &other["--config=".len()..];
                if path.is_empty() {
                    return Err("--config= 后面要跟配置文件路径".to_string());
                }
                config = Some(PathBuf::from(path));
            }
            "--port" => {
                let Some(value) = args.next() else {
                    return Err("--port 后面要跟端口号".to_string());
                };
                port = Some(parse_port(&value)?);
            }
            other if other.starts_with("--port=") => {
                port = Some(parse_port(&other["--port=".len()..])?);
            }
            other => return Err(format!("不认识的参数 `{other}`")),
        }
    }
    Ok(Cli {
        command,
        config,
        port,
    })
}

/// 把命令行里的端口文本解析成数字。
/// `str::parse::<u16>()` 对空串、非数字、超过 65535 的数都返回 Err，这里统一换成一句给人看的话。
fn parse_port(text: &str) -> Result<u16, String> {
    match text.parse::<u16>() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(format!("`{text}` 不是有效的端口号（1–65535）")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Cli, String> {
        parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn no_args_serves_with_default_config() {
        assert_eq!(
            p(&[]),
            Ok(Cli {
                command: Command::Serve,
                config: None,
                port: None
            })
        );
    }

    #[test]
    fn config_flag_both_forms() {
        let want = Ok(Cli {
            command: Command::Serve,
            config: Some(PathBuf::from("/tmp/a.toml")),
            port: None,
        });
        assert_eq!(p(&["--config", "/tmp/a.toml"]), want);
        assert_eq!(p(&["--config=/tmp/a.toml"]), want);
    }

    #[test]
    fn check_subcommand_with_and_without_config() {
        assert_eq!(
            p(&["check"]),
            Ok(Cli {
                command: Command::Check,
                config: None,
                port: None
            })
        );
        assert_eq!(
            p(&["check", "--config", "x.toml"]),
            Ok(Cli {
                command: Command::Check,
                config: Some(PathBuf::from("x.toml")),
                port: None
            })
        );
    }

    #[test]
    fn status_subcommand_and_its_flags() {
        let status = |watch, json| Command::Status { watch, json };
        assert_eq!(p(&["status"]).unwrap().command, status(false, false));
        assert_eq!(
            p(&["status", "--watch"]).unwrap().command,
            status(true, false)
        );
        assert_eq!(
            p(&["status", "--json"]).unwrap().command,
            status(false, true)
        );
        assert_eq!(
            p(&["status", "--config", "x.toml", "--json"]),
            Ok(Cli {
                command: status(false, true),
                config: Some(PathBuf::from("x.toml")),
                port: None
            })
        );
        // 两个开关不能同时用，也不能用在别的子命令上。
        assert!(p(&["status", "--watch", "--json"]).is_err());
        assert!(p(&["--watch"]).unwrap_err().contains("status"));
        assert!(p(&["check", "--json"]).is_err());
        assert!(p(&["status", "status"]).is_err());
        assert!(p(&["check", "status"]).is_err());
    }

    #[test]
    fn port_flag_both_forms_on_every_subcommand() {
        assert_eq!(p(&["--port", "4517"]).unwrap().port, Some(4517));
        assert_eq!(p(&["--port=4517"]).unwrap().port, Some(4517));
        assert_eq!(p(&[]).unwrap().port, None);

        let cli = p(&["check", "--port", "8001"]).unwrap();
        assert_eq!((cli.command, cli.port), (Command::Check, Some(8001)));

        let cli = p(&["status", "--watch", "--port=8001", "--config", "x.toml"]).unwrap();
        assert_eq!(
            cli,
            Cli {
                command: Command::Status {
                    watch: true,
                    json: false
                },
                config: Some(PathBuf::from("x.toml")),
                port: Some(8001)
            }
        );
    }

    #[test]
    fn port_flag_rejects_invalid_values() {
        for bad in ["0", "65536", "-1", "abc", "", "80 "] {
            let err = p(&["--port", bad]).unwrap_err();
            assert!(err.contains("端口"), "{bad:?} → {err}");
        }
        assert!(p(&["--port"]).unwrap_err().contains("--port"));
        assert!(p(&["--port="]).is_err());
    }

    #[test]
    fn help_and_version() {
        assert_eq!(p(&["--help"]).unwrap().command, Command::Help);
        assert_eq!(p(&["check", "-h"]).unwrap().command, Command::Help);
        assert_eq!(p(&["-V"]).unwrap().command, Command::Version);
    }

    #[test]
    fn errors() {
        assert!(p(&["--config"]).unwrap_err().contains("--config"));
        assert!(p(&["--config="]).is_err());
        assert!(p(&["--listen", "x"]).unwrap_err().contains("--listen"));
        // 子命令只能出现在最前面，且只能一次。
        assert!(p(&["check", "check"]).is_err());
        assert!(p(&["--config", "x", "check"]).is_err());
    }
}
