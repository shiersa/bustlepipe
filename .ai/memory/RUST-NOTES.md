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

## 2026-12-08 · `Result` 链：`map_err` / `ok_or_else` + `?`
- 在哪用到：`src/proxy.rs` 的 `try_forward`
- 一句话讲清：`serde_json::from_slice(body).map_err(|e| ProxyError::new(..))?` 把第三方错误换成我们自己的错误再用 `?` 返回；
  `Option` 用 `.ok_or_else(|| err)?` 变成 `Result`。整个流程写成一串「出错就提前返回」，最后在 `forward` 里统一按协议格式化。
- 容易踩的点：`ok_or_else` 接闭包，只在 `None` 时才构造错误；`ok_or(err)` 则无论如何都先构造一次。

## 2026-12-08 · 取 `self` 的方法会「消耗」值
- 在哪用到：`ProxyError::into_response_for(self, ..)`、`reqwest::Response::bytes(self)`
- 一句话讲清：参数是 `self`（不是 `&self`）的方法会拿走所有权，调用后原变量不能再用。
  所以 `try_forward` 里先取 `response.status()` 和 `response.headers()`，最后才调用 `response.bytes()`。

## 2026-12-08 · async 的取消 = 丢弃 future
- 在哪用到：`src/proxy.rs` 的 `send().await`
- 一句话讲清：Rust 的 future 不被 poll 就不前进；调用方断开时 axum 丢弃处理函数的 future，
  里面正在等的 reqwest 请求也一起被丢弃，到后端的连接随之关闭。不需要写额外的取消代码。
- 容易踩的点：用 `tokio::spawn` 放到后台的任务不会随之取消（它有独立的所有权），第 3 步做流式时要注意这点。

## 2026-12-08 · `#[derive(Clone)]` 的共享状态 struct
- 在哪用到：`src/server.rs` 的 `AppState { config: Arc<Config>, client: reqwest::Client }`
- 一句话讲清：axum 每个请求都克隆一份状态，所以状态要 `Clone` 且克隆要便宜。
  字段都是「内部带引用计数」的类型（`Arc`、`reqwest::Client`），克隆只是计数 +1。

## 2026-12-08 · Stream 与 `stream::unfold`
- 在哪用到：`src/sse.rs` 的 `rewrite_stream`，`tests/stream.rs` 的 mock
- 一句话讲清：`Stream` 是「异步的迭代器」：每次被要下一个元素时才去取。`stream::unfold(状态, |状态| async {..})`
  把「循环读后端」写成 Stream：闭包返回 `Some((这一块, 新状态))` 就继续，返回 `None` 就结束。
  `axum::body::Body::from_stream` 再把它变成响应体，axum 发完一块才要下一块。
- 容易踩的点：闭包要拿走状态的所有权（`async move`）并在返回值里交回去，下一次调用再传进来。

## 2026-12-08 · 靠所有权实现取消（Drop）
- 在哪用到：`src/sse.rs`；反向验证见 `tests/stream.rs` 的 `client_disconnect_cancels_backend_stream`
- 一句话讲清：`reqwest::Response` 被放进 Stream 的状态里。调用方断开时 axum 丢弃响应体 → Stream 被丢弃 →
  里面的 Response 被丢弃 → 连接关闭。整个过程没有写一行取消代码。
- 容易踩的点：若改成 `tokio::spawn` 一个后台任务去读后端，再用通道转给响应体，后台任务就不会随之结束，
  取消就失效了。反向验证时专门试过这种写法，测试能抓到。

## 2026-12-08 · `if let ... && ...`（let 链，edition 2024）
- 在哪用到：`src/rewrite.rs` 的 `replace_model`
- 一句话讲清：`if let Some(slot) = v.get_mut("model") && slot.is_string() { .. }` 把「取到值」和「再检查条件」写在一个 if 里，
  不用嵌套两层。需要 edition 2024。

## 2026-12-08 · 字节切片处理：`drain` / `split_inclusive` / `strip_prefix`
- 在哪用到：`src/sse.rs` 的 `SseRewriter`
- 一句话讲清：SSE 按字节处理而不是先转 `String`：后端给的字节块可能把一个 UTF-8 字符切成两半，
  按字节找 `\n` 不会出错。`pending.drain(..=i)` 把前 i+1 个字节移出来（剩下的留在 pending），
  `split_inclusive` 切行时保留行尾，`strip_prefix(b"data:")` 匹配前缀并返回剩余部分。

## 2026-12-08 · 测试里用通道控制节奏：`mpsc` + `Mutex<Option<T>>::take`
- 在哪用到：`tests/stream.rs`
- 一句话讲清：测试握着 `mpsc::Sender`，mock 把 `Receiver` 当响应体，测试想让后端吐什么、什么时候吐，就 send 什么。
  Receiver 只能有一个主人，放在 `Arc<Mutex<Option<..>>>` 里，处理函数用 `.take()` 把它拿走（留下 None）。
  Receiver 被丢弃后 `send` 返回错误，测试据此判断后端连接已被取消。

## 2026-12-08 · `Map::entry(..).or_insert_with(..)`：「没有才插入」
- 在哪用到：`src/rewrite.rs` 的 `rewrite_request`（采样参数补缺省）
- 一句话讲清：`request.entry(key).or_insert_with(|| value.clone())` 一次查找就完成「键不存在才插入」，
  存在就什么都不做——正好对应「调用方给了的参数不覆盖」。闭包版本只在真要插入时才 clone。
- 容易踩的点：`insert` 会无条件覆盖；写「补缺省」时用错成 `insert` 就违反了硬约束。

## 2026-12-08 · serde 的 `#[serde(default)]` 与任意 TOML 值
- 在哪用到：`src/config.rs` 的 `Alias::drop_fields` / `Alias::sampling`
- 一句话讲清：字段上标 `#[serde(default)]`，TOML 里不写时用该类型的 `Default`（空 Vec、空 BTreeMap）。
  `sampling` 的值类型直接用 `serde_json::Value`：serde 能把 TOML 的数字、字符串、布尔反序列化成它，
  之后原样插进请求 JSON，不用为每个采样参数写一个字段。

## 2026-12-08 · `if let Value::Object(map) = &mut request`
- 在哪用到：`src/proxy.rs` 改写请求处
- 一句话讲清：对 `&mut` 引用做模式匹配，拿到的 `map` 是 `&mut Map`——借用枚举内部的数据并原地修改，
  不把它从 `request` 里拿出来。改完 `request` 本身就是新内容。

## 2026-12-08 · `impl Drop`：值被丢弃时自动执行的代码
- 在哪用到：`src/sse.rs` 的 `impl Drop for StreamState`
- 一句话讲清：流式响应有三种结局（正常结束、后端出错、调用方断开），但不管哪种，流的状态最终都会被丢弃恰好一次。
  把「写日志」放进 `drop()`，三种结局都只写一行，不会漏也不会重复。
  结局靠字段 `outcome` 区分：初始设为 `client_disconnected`，走到正常结束或出错分支时改掉。
- 容易踩的点：`drop()` 里不能 `.await`（它是同步函数），所以这里只做 `eprintln!` 这种立即完成的事。

## 2026-12-08 · `Option::as_deref` 与 `env!`
- 在哪用到：`src/log.rs`、`src/main.rs`
- 一句话讲清：`self.alias.as_deref()` 把 `&Option<String>` 变成 `Option<&str>`，不用 clone 就能 `unwrap_or("-")`。
  `env!("CARGO_PKG_VERSION")` 是编译期宏，把 Cargo.toml 里的版本号直接嵌进二进制，启动日志里打印出来便于确认跑的是哪个版本。

## 2026-12-08 · `Map::remove` 拿走所有权再按需放回
- 在哪用到：`src/rewrite.rs` 的 `rewrite_reasoning_effort`
- 一句话讲清：`request.remove("reasoning_effort")` 把值从 map 里移出来，返回 `Option<Value>`。
  之后不管走哪条分支，「字段已经不在了」是默认状态；只有查表命中时才 `insert` 回去。
  这样「表外的值不透传」不需要额外的删除代码，也不会忘删。

## 2026-12-08 · 手写命令行解析：迭代器的 `while let ... = it.next()`
- 在哪用到：`src/cli.rs` 的 `parse`
- 一句话讲清：`for arg in args` 每轮只能拿一个参数；`--config <路径>` 要「当前参数 + 下一个参数」，
  所以改成 `let mut args = args.into_iter(); while let Some(arg) = args.next() { .. args.next() .. }`，
  在循环体里多推进一步。参数类型写成 `impl IntoIterator<Item = String>`，`main` 传 `std::env::args().skip(1)`，测试直接传 Vec。
- 容易踩的点：`match arg.as_str()` 才能拿 `String` 和字符串字面量比较；带守卫的分支 `"check" if 条件 =>` 让「子命令只能在最前面」这条规则写在 match 里。

## 2026-12-08 · `Option::or_else` 与 `ExitCode::from`
- 在哪用到：`src/main.rs`
- 一句话讲清：`cli.config.or_else(config::default_path)`：有 `--config` 就用它，没有才调用函数算默认路径（函数名本身就能当闭包传）。
  `ExitCode::from(2)` 返回指定退出码；用法错误用 2、运行错误用 1 是命令行工具的惯例，脚本可以据此区分。

## 2026-12-08 · 递归函数 + `split_once`：按点分路径删嵌套字段
- 在哪用到：`src/rewrite.rs` 的 `remove_path`
- 一句话讲清：`path.split_once('.')` 把 `"output_config.format"` 切成 `Some(("output_config", "format"))`，没有点时返回 `None`。
  函数每次处理第一段，再对下一层对象调用自己（递归），直到只剩最后一段时直接 `remove`。
- 容易踩的点：往下走要拿下一层的**可变**引用：`if let Some(Value::Object(inner)) = map.get_mut(head)`，
  这里同时完成了「键存在」和「它是对象」两个判断；借用规则保证递归期间外层 map 不会被别处改动。

## 2026-12-14 · RAII 守卫：把收尾写在 `Drop` 里
- 在哪用到：`src/stats.rs` 的 `InFlight`，`src/log.rs` 的 `_in_flight` 字段
- 一句话讲清：`InFlight::new` 时计数 +1，`Drop` 里 -1。请求不管怎么结束（正常返回、`?` 提前返回、
  调用方断开导致 future 被丢弃、流式响应很久后才流完），这个值都会被丢弃恰好一次，所以计数不会漏减。
- 容易踩的点：流式响应会把日志克隆一份交给流，所以守卫包在 `Arc` 里——两份都丢弃后才真正执行 `Drop`，不会减两次。
  字段名用下划线开头（`_in_flight`）表示「只靠存在起作用、没人读它」，编译器就不报未使用。

## 2026-12-14 · `AtomicUsize` 与 `Mutex`：两种共享可变状态
- 在哪用到：`src/stats.rs` 的 `Stats`
- 一句话讲清：`Arc<Stats>` 被所有请求共享，而 `Arc` 只给只读访问；要改里面的数据得用「内部可变性」。
  单个整数的加减用 `AtomicUsize`（不用锁）；要「先看再改」的队列用 `Mutex`，`lock()` 返回的守卫离开作用域时自动解锁。
- 容易踩的点：标准库的 `Mutex` 不能跨 `.await` 持有；这里锁只包住内存操作，所以不需要 tokio 的异步锁。
  持锁线程 panic 会让锁「中毒」，`lock()` 返回 `Err`；统计数据坏了无妨，用 `unwrap_or_else(PoisonError::into_inner)` 继续用。

## 2026-12-14 · 把「现在」当参数传：不靠 sleep 测时间逻辑
- 在哪用到：`src/stats.rs` 的 `record_at` / `summary_at`
- 一句话讲清：对外的 `record()` / `summary()` 只是用 `Instant::now()` 调 `_at` 版本；测试直接传 `t0 + 61 分钟`
  来检查记录过期，不用真的等。`Instant` 是单调时钟，可以和 `Duration` 相加，系统时间被调整也不影响。

## 2026-12-14 · 带数据的枚举成员与 `match &mut`
- 在哪用到：`src/cli.rs` 的 `Command::Status { watch, json }`
- 一句话讲清：枚举成员可以自带字段，只有 `status` 需要的开关就放在它里面，别的子命令没有这些字段。
  `match &mut command { Command::Status { watch, .. } => *watch = true, .. }`：借可变引用来匹配，
  `watch` 是指向枚举内部 bool 的 `&mut bool`，解引用后就地修改。

## 2026-12-14 · `join_all`：同时等一批 future
- 在哪用到：`src/status.rs` 的 `build_report`
- 一句话讲清：`iter().map(|..| probe_backend(..))` 只是造出一批还没开始跑的 future（Rust 的 future 是惰性的，不 await 不动）；
  `join_all(..).await` 把它们一起推进，全部完成后按原顺序给结果。总耗时是最慢的那个，不是全部相加。
- 容易踩的点：async 块里用 `?` 时编译器不知道错误类型，要在末尾写 `Ok::<_, reqwest::Error>(..)` 标出来。

## 2026-12-14 · `&dyn Error` 与 `source()` 错误链
- 在哪用到：`src/status.rs` 的 `root_cause`
- 一句话讲清：错误可以一层包一层，`source()` 返回被包住的下一层。参数写 `&dyn std::error::Error`
  表示「任何实现了 Error 的类型」，循环里每一层的具体类型都不同，所以只能用 trait 对象。

## 2026-12-14 · `str::parse::<u16>()`：让类型替你做范围检查
- 在哪用到：`src/cli.rs` 的 `parse_port`
- 一句话讲清：`text.parse::<u16>()` 把字符串解析成 0–65535 的整数，空串、非数字、超范围都返回 `Err`。
  `::<u16>` 这种写法叫 turbofish，用来告诉 `parse` 要解析成哪种类型。端口字段的类型就是 `Option<u16>`，
  超范围的端口在类型层面就不存在，后面的代码不用再检查。
- 容易踩的点：`match` 分支可以带守卫 `Ok(port) if port != 0 => ..`，把「解析成功但值不合适」和「解析失败」并到同一个兜底分支。
