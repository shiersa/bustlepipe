//! 命令行参数。形态很小，手写解析，不引入参数解析库。
//!
//! ```text
//! bustlepipe [--config <路径>]          启动服务
//! bustlepipe check [--config <路径>]    只校验配置，不启动服务
//! bustlepipe --help | --version
//! ```
//!
//! 不传 `--config` 时用 `~/.config/bustlepipe/config.toml`。监听地址只在配置文件里写，不提供命令行覆盖。

use std::path::PathBuf;

pub const USAGE: &str = "\
用法：
  bustlepipe [--config <路径>]          启动服务
  bustlepipe check [--config <路径>]    只校验配置，不启动服务
  bustlepipe --help | --version

不传 --config 时读 ~/.config/bustlepipe/config.toml。";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve,
    Check,
    Help,
    Version,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Cli {
    pub command: Command,
    /// `None` 表示用默认路径。
    pub config: Option<PathBuf>,
}

/// 解析参数（不含程序名本身）。出错时返回给人看的错误信息。
///
/// 参数类型 `impl IntoIterator<Item = String>`：调用方可以传 `std::env::args().skip(1)`，
/// 测试里也可以直接传一个 `Vec<String>`，不用为测试另写一套。
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Cli, String> {
    let mut command = Command::Serve;
    let mut config = None;
    // `into_iter()` 拿到迭代器；`--config` 需要「再取下一个」，所以用 while let + next() 手动推进。
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                return Ok(Cli {
                    command: Command::Help,
                    config: None,
                });
            }
            "-V" | "--version" => {
                return Ok(Cli {
                    command: Command::Version,
                    config: None,
                });
            }
            "check" if command == Command::Serve && config.is_none() => command = Command::Check,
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
            other => return Err(format!("不认识的参数 `{other}`")),
        }
    }
    Ok(Cli { command, config })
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
                config: None
            })
        );
    }

    #[test]
    fn config_flag_both_forms() {
        let want = Ok(Cli {
            command: Command::Serve,
            config: Some(PathBuf::from("/tmp/a.toml")),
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
                config: None
            })
        );
        assert_eq!(
            p(&["check", "--config", "x.toml"]),
            Ok(Cli {
                command: Command::Check,
                config: Some(PathBuf::from("x.toml"))
            })
        );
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
