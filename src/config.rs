//! 配置：读 TOML、校验、按别名查后端。
//!
//! 配置形状（完整示例见仓库根目录 `config.example.toml`）：
//!
//! ```toml
//! listen = "0.0.0.0:4517"
//! default_alias = "local-main"      # 别名 `local` 指向它
//!
//! [backends.some-backend]
//! base_url = "http://127.0.0.1:8080"
//! protocols = ["openai", "anthropic"]
//!
//! [aliases.local-main]
//! backend = "some-backend"
//! model = "real-model-id-on-backend"
//! context_length = 32768
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// 默认别名的名字。它不在 `[aliases]` 里单独配置，而是由 `default_alias` 指定指向谁。
pub const DEFAULT_ALIAS: &str = "local";

/// 整个配置文件。
///
/// `#[derive(Deserialize)]` 让 serde 在编译期生成「从 TOML 解析成这个结构体」的代码，
/// 字段名就是 TOML 里的键名。`deny_unknown_fields` 让拼错的键直接报错，
/// 而不是被悄悄忽略——配置错了要在启动时就发现。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// 监听地址。没写时用 `default_listen()` 的返回值。
    #[serde(default = "default_listen")]
    pub listen: String,
    /// 别名 `local` 指向的别名名字。
    pub default_alias: String,
    /// 后端名 → 后端。用 BTreeMap 而不是 HashMap：键按字母序排列，
    /// `/v1/models` 和错误信息里列出别名时顺序稳定，测试也好写。
    pub backends: BTreeMap<String, Backend>,
    /// 别名名 → 别名配置。
    pub aliases: BTreeMap<String, Alias>,
}

fn default_listen() -> String {
    "0.0.0.0:4517".to_string()
}

/// 把监听地址的端口换掉，地址部分不动：`("0.0.0.0:4517", 8001)` → `"0.0.0.0:8001"`。
/// 命令行的 `--port` 用它覆盖配置里的端口。
pub fn with_port(listen: &str, port: u16) -> String {
    // 从右边找冒号：IPv6 地址（`[::]:4517`）本身带冒号，端口总在最后一个冒号之后。
    match listen.rsplit_once(':') {
        Some((host, _old_port)) => format!("{host}:{port}"),
        // 配置里只写了地址、没写端口（这样的配置启动时本来也绑不上）：直接接上端口。
        None => format!("{listen}:{port}"),
    }
}

/// 一个推理后端。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backend {
    /// 例如 `http://127.0.0.1:8080`，不带末尾的 `/v1`。
    pub base_url: String,
    /// 这个后端支持哪些协议。bustlepipe 只做同协议转发，不支持就报错。
    pub protocols: Vec<Protocol>,
}

/// 调用方协议。
///
/// `rename_all = "lowercase"` 让 TOML 里写 `"openai"` / `"anthropic"`。
/// 派生 `Clone, Copy`：这是个没有堆数据的小枚举，按值复制比借用更省事。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Openai,
    Anthropic,
}

impl Protocol {
    /// 配置里和错误信息里用的名字。
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Openai => "openai",
            Protocol::Anthropic => "anthropic",
        }
    }
}

/// 一个别名：指向哪个后端、后端上的真实 model id。
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    /// `[backends]` 里的后端名。
    pub backend: String,
    /// 后端认的真实 model id（mlx_vlm.server 用权重目录路径当 id）。
    pub model: String,
    /// `/v1/models` 里报告的上下文长度。没写就不报。
    pub context_length: Option<u64>,
    /// 调用方没表达思考偏好时，注入 `enable_thinking = <这个值>`。没写就不注入，交给后端默认。
    pub thinking_default: Option<bool>,
    /// 从请求里剔除的字段（后端静默接受但不生效、或会出错的字段）。调用方给了也剔除。
    /// 支持点分路径删嵌套字段，如 `output_config.format`（键名本身含点的字段无法表达）。
    /// `#[serde(default)]`：TOML 里不写时用 `Vec::default()`，即空列表。
    #[serde(default)]
    pub drop_fields: Vec<String>,
    /// 采样参数默认值：请求顶层没有这个键才补上；调用方给了的不覆盖。
    /// 值用 `serde_json::Value` 存：TOML 的数字、字符串、布尔都能直接放进请求 JSON。
    #[serde(default)]
    pub sampling: BTreeMap<String, serde_json::Value>,
    /// `reasoning_effort` 取值对照表（DECISIONS D-12）：调用方的值（小写）→ 这个模型认的值。
    /// 表里没有的值不透传（模型模板会 500），退化成 `enable_thinking` 开/关。
    /// 所以想原样保留的档位也要写进表，例如 `high = "high"`。
    #[serde(default)]
    pub reasoning_effort_map: BTreeMap<String, String>,
}

/// 一次别名查询的结果。
///
/// 这里的 `'a` 是**生命周期参数**：它表示结构体里的几个引用都借自同一个 `Config`，
/// 只要 `Resolved` 还在用，那个 `Config` 就不能被释放或修改。
/// 用引用而不是克隆，是因为每个请求都要查一次，没必要复制字符串。
#[derive(Debug)]
pub struct Resolved<'a> {
    /// 实际命中的别名名（请求 `local` 时这里是 `default_alias` 的值）。
    pub alias_name: &'a str,
    pub alias: &'a Alias,
    pub backend_name: &'a str,
    pub backend: &'a Backend,
}

/// 配置加载失败的原因。
///
/// 用枚举把几类错误区分开，调用方（main）只需要把它打印出来。
#[derive(Debug)]
pub enum ConfigError {
    Read(std::io::Error),
    Parse(toml::de::Error),
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Read(e) => write!(f, "读取失败：{e}"),
            ConfigError::Parse(e) => write!(f, "TOML 解析失败：{e}"),
            ConfigError::Invalid(msg) => write!(f, "配置无效：{msg}"),
        }
    }
}

impl std::error::Error for ConfigError {}

// 实现 `From` 之后，在返回 `Result<_, ConfigError>` 的函数里可以直接对
// io / toml 的错误用 `?`：`?` 会自动调用 `From::from` 把它转成 ConfigError。
impl From<std::io::Error> for ConfigError {
    fn from(e: std::io::Error) -> Self {
        ConfigError::Read(e)
    }
}

impl From<toml::de::Error> for ConfigError {
    fn from(e: toml::de::Error) -> Self {
        ConfigError::Parse(e)
    }
}

/// 固定的配置路径 `~/.config/bustlepipe/config.toml`。
///
/// 返回 `Option`：拿不到 HOME 环境变量时是 `None`，由调用方决定怎么报错。
pub fn default_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join(".config")
            .join("bustlepipe")
            .join("config.toml"),
    )
}

impl Config {
    /// 从文件读取并校验。
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = std::fs::read_to_string(path)?; // io::Error → ConfigError::Read
        Config::from_toml_str(&text)
    }

    /// 从字符串解析并校验。测试直接用这个，不碰文件系统。
    pub fn from_toml_str(text: &str) -> Result<Config, ConfigError> {
        let config: Config = toml::from_str(text)?; // toml::de::Error → ConfigError::Parse
        config.validate()?;
        Ok(config)
    }

    /// 解析之后的语义检查：引用的名字都要存在。
    fn validate(&self) -> Result<(), ConfigError> {
        if self.aliases.is_empty() {
            return Err(ConfigError::Invalid("[aliases] 至少要有一个别名".into()));
        }
        if self.aliases.contains_key(DEFAULT_ALIAS) {
            return Err(ConfigError::Invalid(format!(
                "别名 `{DEFAULT_ALIAS}` 是保留名，用 default_alias 指定它指向谁"
            )));
        }
        if !self.aliases.contains_key(&self.default_alias) {
            return Err(ConfigError::Invalid(format!(
                "default_alias = `{}`，但 [aliases] 里没有这个别名",
                self.default_alias
            )));
        }
        // `for (name, alias) in &self.aliases`：借用遍历，不拿走 map 的所有权。
        for (name, alias) in &self.aliases {
            if !self.backends.contains_key(&alias.backend) {
                return Err(ConfigError::Invalid(format!(
                    "别名 `{name}` 指向后端 `{}`，但 [backends] 里没有它",
                    alias.backend
                )));
            }
            // model 由 bustlepipe 自己管，不允许被剔除或被「补缺省」。
            if alias.drop_fields.iter().any(|f| f == "model")
                || alias.sampling.contains_key("model")
            {
                return Err(ConfigError::Invalid(format!(
                    "别名 `{name}`：drop_fields / sampling 里不能出现 `model`"
                )));
            }
            // 查表前会把调用方的值转成小写并去掉首尾空格，所以表的键也必须是这种形式，否则永远匹配不上。
            for (key, value) in &alias.reasoning_effort_map {
                if key.is_empty() || *key != key.trim().to_lowercase() {
                    return Err(ConfigError::Invalid(format!(
                        "别名 `{name}`：reasoning_effort_map 的键 `{key}` 必须是非空、小写、无首尾空格"
                    )));
                }
                if value.trim().is_empty() {
                    return Err(ConfigError::Invalid(format!(
                        "别名 `{name}`：reasoning_effort_map 里 `{key}` 的值不能为空"
                    )));
                }
            }
            // 点分路径不能有空段（`a..b`、`.a`、`a.`），否则永远匹配不上，多半是笔误。
            if let Some(f) = alias
                .drop_fields
                .iter()
                .find(|f| f.split('.').any(|seg| seg.is_empty()))
            {
                return Err(ConfigError::Invalid(format!(
                    "别名 `{name}`：drop_fields 里的 `{f}` 有空段"
                )));
            }
            // 同一个字段既剔除又补缺省，结果取决于执行顺序，说明配置写错了。
            if let Some(f) = alias
                .drop_fields
                .iter()
                .find(|f| alias.sampling.contains_key(f.as_str()))
            {
                return Err(ConfigError::Invalid(format!(
                    "别名 `{name}`：字段 `{f}` 同时出现在 drop_fields 和 sampling 里"
                )));
            }
        }
        for (name, backend) in &self.backends {
            if backend.protocols.is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "后端 `{name}` 的 protocols 不能为空"
                )));
            }
        }
        Ok(())
    }

    /// 按调用方给的名字查别名。查不到返回 `None`——**不回落到默认别名**（BRIEF 硬约束）。
    ///
    /// 返回值里的 `'_` 是省略写法：生命周期跟 `&self` 绑定，
    /// 即「返回的引用都借自这个 Config」。
    pub fn resolve(&self, requested: &str) -> Option<Resolved<'_>> {
        let alias_name: &str = if requested == DEFAULT_ALIAS {
            &self.default_alias
        } else {
            requested
        };
        // `get_key_value` 同时拿回 map 里存的键：返回的 alias_name 就借自 Config，
        // 而不是借自调用方传进来的 `requested`，生命周期才对得上。
        let (alias_name, alias) = self.aliases.get_key_value(alias_name)?;
        // validate() 已保证后端存在，这里仍用 `?` 而不是 unwrap，避免 panic。
        let (backend_name, backend) = self.backends.get_key_value(&alias.backend)?;
        Some(Resolved {
            alias_name,
            alias,
            backend_name,
            backend,
        })
    }

    /// 所有可用别名：`local` 排第一，其余按字母序。用于 `/v1/models` 和 404 错误信息。
    pub fn alias_names(&self) -> Vec<&str> {
        let mut names = vec![DEFAULT_ALIAS];
        names.extend(self.aliases.keys().map(|k| k.as_str()));
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
        default_alias = "local-main"

        [backends.a]
        base_url = "http://127.0.0.1:1"
        protocols = ["openai", "anthropic"]

        [backends.b]
        base_url = "http://127.0.0.1:2"
        protocols = ["openai"]

        [aliases.local-main]
        backend = "a"
        model = "model-a"
        context_length = 1000

        [aliases.local-think]
        backend = "b"
        model = "model-b"
    "#;

    #[test]
    fn with_port_replaces_only_the_port() {
        assert_eq!(with_port("0.0.0.0:4517", 8001), "0.0.0.0:8001");
        assert_eq!(with_port("127.0.0.1:4517", 8001), "127.0.0.1:8001");
        assert_eq!(with_port("[::]:4517", 8001), "[::]:8001");
        assert_eq!(with_port("localhost", 8001), "localhost:8001");
    }

    #[test]
    fn parses_sample_and_fills_default_listen() {
        let c = Config::from_toml_str(SAMPLE).unwrap();
        assert_eq!(c.listen, "0.0.0.0:4517");
        assert_eq!(
            c.backends["b"].protocols,
            vec![Protocol::Openai],
            "protocols 按小写名解析"
        );
    }

    #[test]
    fn example_config_in_repo_is_valid() {
        // include_str! 在编译期把文件内容嵌成 &'static str；路径相对于本源文件。
        let text = include_str!("../config.example.toml");
        let c = Config::from_toml_str(text).unwrap();
        assert!(c.resolve("local").is_some());
    }

    #[test]
    fn resolves_named_alias() {
        let c = Config::from_toml_str(SAMPLE).unwrap();
        let r = c.resolve("local-think").unwrap();
        assert_eq!(r.alias_name, "local-think");
        assert_eq!(r.alias.model, "model-b");
        assert_eq!(r.backend_name, "b");
        assert_eq!(r.backend.base_url, "http://127.0.0.1:2");
    }

    #[test]
    fn default_alias_local_points_to_default_alias_target() {
        let c = Config::from_toml_str(SAMPLE).unwrap();
        let r = c.resolve("local").unwrap();
        assert_eq!(r.alias_name, "local-main");
        assert_eq!(r.alias.model, "model-a");
    }

    #[test]
    fn unknown_alias_does_not_fall_back() {
        let c = Config::from_toml_str(SAMPLE).unwrap();
        assert!(c.resolve("local-nope").is_none());
        assert!(c.resolve("model-a").is_none(), "后端真实 id 不是别名");
        assert!(c.resolve("").is_none());
    }

    #[test]
    fn alias_names_lists_local_first() {
        let c = Config::from_toml_str(SAMPLE).unwrap();
        assert_eq!(c.alias_names(), vec!["local", "local-main", "local-think"]);
    }

    /// 把 SAMPLE 里的一段替换掉，断言校验报 Invalid 且信息里含 `needle`。
    fn assert_invalid(text: &str, needle: &str) {
        match Config::from_toml_str(text) {
            Err(ConfigError::Invalid(msg)) => {
                assert!(msg.contains(needle), "错误信息 `{msg}` 应含 `{needle}`")
            }
            other => panic!("应当校验失败，实际 {other:?}"),
        }
    }

    #[test]
    fn rejects_default_alias_missing() {
        let text = SAMPLE.replace(
            r#"default_alias = "local-main""#,
            r#"default_alias = "local-x""#,
        );
        assert_invalid(&text, "local-x");
    }

    #[test]
    fn rejects_alias_pointing_to_missing_backend() {
        let text = SAMPLE.replace(r#"backend = "b""#, r#"backend = "zzz""#);
        assert_invalid(&text, "zzz");
    }

    #[test]
    fn rejects_reserved_local_alias() {
        let text = format!("{SAMPLE}\n[aliases.local]\nbackend = \"a\"\nmodel = \"m\"\n");
        assert_invalid(&text, "保留名");
    }

    #[test]
    fn parses_rewrite_settings() {
        let text = SAMPLE.replace(
            "context_length = 1000",
            "context_length = 1000\n\
             thinking_default = false\n\
             drop_fields = [\"enable_mtp\"]\n\
             sampling = { temperature = 1.0, top_k = 20 }",
        );
        let c = Config::from_toml_str(&text).unwrap();
        let a = &c.aliases["local-main"];
        assert_eq!(a.thinking_default, Some(false));
        assert_eq!(a.drop_fields, vec!["enable_mtp"]);
        assert_eq!(a.sampling["temperature"], serde_json::json!(1.0));
        assert_eq!(a.sampling["top_k"], serde_json::json!(20));
        // 没写这些键的别名取默认：不注入、不剔除、不补。
        let b = &c.aliases["local-think"];
        assert_eq!(b.thinking_default, None);
        assert!(b.drop_fields.is_empty() && b.sampling.is_empty());
    }

    #[test]
    fn rejects_model_in_drop_fields_or_sampling() {
        let text = SAMPLE.replace(
            "context_length = 1000",
            "context_length = 1000\ndrop_fields = [\"model\"]",
        );
        assert_invalid(&text, "model");
        let text = SAMPLE.replace(
            "context_length = 1000",
            "context_length = 1000\nsampling = { model = \"x\" }",
        );
        assert_invalid(&text, "model");
    }

    #[test]
    fn rejects_drop_field_with_empty_segment() {
        for bad in ["a..b", ".a", "a.", ""] {
            let text = SAMPLE.replace(
                "context_length = 1000",
                &format!("context_length = 1000\ndrop_fields = [\"{bad}\"]"),
            );
            assert_invalid(&text, "空段");
        }
    }

    #[test]
    fn rejects_field_both_dropped_and_defaulted() {
        let text = SAMPLE.replace(
            "context_length = 1000",
            "context_length = 1000\ndrop_fields = [\"top_k\"]\nsampling = { top_k = 20 }",
        );
        assert_invalid(&text, "top_k");
    }

    #[test]
    fn rejects_bad_reasoning_effort_map_keys() {
        for bad in ["\"High\" = \"high\"", "\" low\" = \"low\"", "medium = \"\""] {
            let text = SAMPLE.replace(
                "context_length = 1000",
                &format!("context_length = 1000\nreasoning_effort_map = {{ {bad} }}"),
            );
            assert_invalid(&text, "reasoning_effort_map");
        }
    }

    #[test]
    fn rejects_empty_protocols() {
        let text = SAMPLE.replace(r#"protocols = ["openai"]"#, "protocols = []");
        assert_invalid(&text, "protocols");
    }

    #[test]
    fn rejects_unknown_keys() {
        let text = SAMPLE.replace("context_length = 1000", "context_lenght = 1000");
        assert!(matches!(
            Config::from_toml_str(&text),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn rejects_unknown_protocol() {
        let text = SAMPLE.replace(r#"protocols = ["openai"]"#, r#"protocols = ["grpc"]"#);
        assert!(matches!(
            Config::from_toml_str(&text),
            Err(ConfigError::Parse(_))
        ));
    }
}
