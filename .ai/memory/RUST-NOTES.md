# RUST-NOTES · Rust 概念账

<!-- 用户借本项目学 Rust。代码里第一次用到某个概念时追加一条，写给用户读。
     只在尾部追加。格式见 .ai/rules/01-memory.md。 -->

## 2026-12-08 · serde 派生反序列化
- 在哪用到：`src/config.rs` 的 `Config` / `Backend` / `Alias`
- 一句话讲清：`#[derive(Deserialize)]` 让编译器生成「TOML → 结构体」的代码，字段名即键名。
  `#[serde(deny_unknown_fields)]` 让拼错的键（如 `context_lenght`）直接解析失败，
  `#[serde(default = "default_listen")]` 给缺省字段兜底。
- 容易踩的点：`Option<T>` 字段在 TOML 里不写就是 `None`，不需要额外标注。

## 2026-12-08 · 自定义错误枚举 + `From` + `?`
- 在哪用到：`src/config.rs` 的 `ConfigError`、`Config::load`
- 一句话讲清：`?` 遇到 `Err(e)` 时提前返回，并自动调用 `From::from(e)` 转成函数声明的错误类型。
  所以给 `ConfigError` 实现了 `From<std::io::Error>` 和 `From<toml::de::Error>` 后，
  `std::fs::read_to_string(path)?` 和 `toml::from_str(text)?` 就能直接写在同一个函数里。
- 容易踩的点：要被 `{e}` 打印，得实现 `Display`；要当标准错误用，再 `impl std::error::Error`。

## 2026-12-08 · 生命周期参数 `'a`（返回借用而不是克隆）
- 在哪用到：`src/config.rs` 的 `Resolved<'a>`、`Config::resolve(&self, ..) -> Option<Resolved<'_>>`
- 一句话讲清：`Resolved` 里放的是指向 Config 内部的引用，`'a` 告诉编译器「这些引用活不过那个 Config」。
  这样每次请求查别名都不用复制字符串。
- 容易踩的点：`resolve` 里用 `get_key_value` 拿回 map 自己存的键。若直接返回参数 `requested`，
  它借自调用方的字符串而不是 Config，生命周期对不上，编译不过。

## 2026-12-08 · `Option` 与 `?`、`let ... else`
- 在哪用到：`Config::resolve`、`config::default_path`、`main`
- 一句话讲清：在返回 `Option` 的函数里，`x?` 遇到 `None` 就直接返回 `None`。
  `let Some(path) = ... else { return ...; };` 是「拿到值就绑定，拿不到就走 else 并必须离开当前函数」。

## 2026-12-08 · `Arc` 共享只读状态
- 在哪用到：`src/server.rs` 的 `AppState = Arc<Config>`
- 一句话讲清：多个并发请求要同时读同一份配置。`Arc` 是线程安全的引用计数指针，克隆它只是计数 +1，
  不复制 Config。配置启动后不变（不做热重载），所以不需要 `Mutex`。

## 2026-12-08 · async / tokio / axum 处理函数
- 在哪用到：`src/main.rs` 的 `#[tokio::main]`，`src/server.rs` 的 `list_models`
- 一句话讲清：Rust 标准库没有异步运行时，`#[tokio::main]` 先建运行时再跑 `async fn main`。
  `.await` 表示「这里可能要等 I/O，先让出线程」。axum 的处理函数是 async fn，参数用「提取器」声明想要什么，
  例如 `State(config): State<AppState>` 取共享状态（左边是模式解构，直接拆出里面的 Arc）。

## 2026-12-08 · 库 + 薄 main + 集成测试
- 在哪用到：`src/lib.rs`、`src/main.rs`、`tests/models.rs`、`tests/common/mod.rs`
- 一句话讲清：逻辑放库里，`main.rs` 只负责读配置、绑端口。`tests/` 下每个文件是独立测试程序，
  能 `use bustlepipe::...` 在随机端口（绑 `127.0.0.1:0`）起真实服务来测；公共辅助放 `tests/common/mod.rs`，
  它不会被当成测试程序。`#[tokio::test]` 是测试版的 `#[tokio::main]`。
