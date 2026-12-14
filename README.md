# bustlepipe

> An alias-routing proxy in front of local LLM inference servers (MLX etc.). Callers use stable aliases;
> backend addresses, model ids, thinking switches and sampling defaults live in one config file.

本机推理服务前面的一层转换代理，用 Rust 写的单进程 HTTP 服务。

调用方（Claude Code、脚本、评测流水线……）只认 bustlepipe 和几个**按用途命名的稳定别名**，比如
`local`、`local-main`、`local-think`。后端在哪个端口、真实 model id 是什么、思考开关怎么写、
采样参数默认值是多少，这些差异都在 bustlepipe 的配置里处理。**换模型时只改 bustlepipe 配置并重启，调用方不用改。**

名字取自高炉的热风围管（bustle pipe）：一路热风进来，分配到四周每个风口。

## 为什么要有它

本地模型换得很勤。每换一次，下面这些都可能跟着变：

- 端口和地址；
- model id（例如 `mlx_vlm.server` 用权重目录路径当 id）；
- 思考开关的写法和可选值（不同模型的聊天模板认的 `reasoning_effort` 取值不同，传错直接 500）；
- 采样参数的推荐值；
- 后端能力（例如开了投机解码的后端不支持结构化输出）。

没有这一层时，这些差异只能写进每个调用方。bustlepipe 把它们集中到一个地方维护。

## 功能

- **别名路由**：每个别名映射到「后端地址 + 后端真实 model id」。`local` 是默认别名，指向配置里指定的别名。
  **未知别名返回 404 并列出可用别名，不会悄悄回落到默认别名。**
- **同协议转发**：
  - `POST /v1/chat/completions`（OpenAI）
  - `POST /v1/messages`、`POST /v1/messages/count_tokens`（Anthropic，查询串原样转发）
  - `GET /v1/models`：只列别名，带配置里的 `context_length`
- **请求改写**（按别名配置，调用方给了的参数一律不覆盖）：
  - 思考默认值：调用方没表达思考偏好时注入 `enable_thinking`；
  - `reasoning_effort` 取值对照表：把调用方的值换成这个模型认的值，表外的值退化成开/关，不会把模板不认的值传下去；
  - 采样参数补缺省；
  - 剔除无效字段（支持点分路径删嵌套字段，如 `output_config.format`）。
- **响应改写**：只把 `model` 字段从后端真实 id 换回别名，其余原样透传。
  SSE 流式响应逐块转发、不缓冲（只暂存未收完的半行）。
- **错误**：bustlepipe 自己产生的错误按调用方协议的格式返回（OpenAI 或 Anthropic）；后端返回的错误原样透传。
- **访问日志**：每个请求一行（别名、后端、状态码、耗时），不记请求内容。

## 不做

跨协议翻译（Anthropic ↔ OpenAI）、推理服务的启停与内存调度、配置热重载、排队与限流、鉴权、
`/v1/responses` 等其他端点、响应侧思考字段的统一。

## 快速开始

需要 Rust 工具链（[rustup](https://rustup.rs)）。

```bash
git clone https://github.com/shiersa/bustlepipe.git
cd bustlepipe
cargo build --release

# 配置：从示例复制，改成你的后端
mkdir -p ~/.config/bustlepipe
cp config.example.toml ~/.config/bustlepipe/config.toml
$EDITOR ~/.config/bustlepipe/config.toml

# 校验配置（不启动服务），打印别名摘要
target/release/bustlepipe check

# 前台运行
target/release/bustlepipe
```

试一下：

```bash
curl -s http://127.0.0.1:4517/v1/models
curl -s http://127.0.0.1:4517/v1/chat/completions \
  -H 'content-type: application/json' \
  -d '{"model":"local","messages":[{"role":"user","content":"hi"}]}'
```

### 命令行

```text
bustlepipe [--config <路径>]          启动服务
bustlepipe check [--config <路径>]    只校验配置，不启动服务
bustlepipe status [--config <路径>] [--watch | --json]
                                      查看正在运行的 bustlepipe 的状态
bustlepipe --help | --version
```

不传 `--config` 时读 `~/.config/bustlepipe/config.toml`。

监听地址写在配置文件的 `listen` 里（省略时默认 `0.0.0.0:4517`）。三种用法都可以加 `--port <端口>`
临时换一个端口，只换端口、地址部分不变：

```bash
target/release/bustlepipe --port 8001           # 在 8001 上启动
target/release/bustlepipe status --port 8001    # 查看 8001 上那个实例的状态
```

用 `--port` 启动的实例，`status` 也要带同样的 `--port` 才找得到它。

### 查看状态

`bustlepipe status` 向正在运行的 bustlepipe 要状态并打印在终端里（按配置里的 `listen` 找到它，可用 `--port` 另指端口）：

```text
bustlepipe 0.1.0 · 监听 0.0.0.0:4517 · 已运行 2天 03:04:05（2026-12-08 23:40:12 启动）· 处理中 1

别名
  local       = local-main
  local-main  → backend-a  近 60 分钟 12 次
  local-think → backend-b  近 60 分钟 0 次

后端
  backend-a  在线    http://127.0.0.1:8001  模型列表：example-org/example-model-a
  backend-b  连不上  http://127.0.0.1:8002  Connection refused (os error 61)

近 60 分钟：12 次请求 · 4xx 1 · 5xx 2 · 流中断 0
最近一条：2026-12-14 13:20:01 · local-main · 200 · stream=done · 0.68s
```

- `--watch` 每 2 秒刷新一次（Ctrl-C 退出）；`--json` 输出原始 JSON，方便脚本处理。
- 后端状态来自一次 `GET <base_url>/v1/models` 探测（限时 2 秒，不触发推理）：`在线`、`连不上`，
  或 `无响应`（连上了但限时内没回应——串行的推理服务正在生成时常见，不一定是故障）。
  「模型列表」是后端自己列出的，有的后端会把本机缓存的模型都列上，列出不等于已加载。
- 请求统计只在内存里，覆盖最近 60 分钟，重启清零；`处理中` 包含还没流完的流式响应。
- 数据来自只读接口 `GET /status`（JSON），也可以直接 `curl http://127.0.0.1:4517/status`。
  它和其他端点一样不鉴权，会给出后端地址和后端模型名，见下面的安全提示。

## 配置

完整示例和逐项说明见 [`config.example.toml`](config.example.toml)。结构如下：

```toml
listen = "0.0.0.0:4517"          # 省略时默认这个
default_alias = "local-main"      # 别名 local 指向它

[backends.backend-a]
base_url = "http://127.0.0.1:8001"           # 不带 /v1
protocols = ["openai", "anthropic"]          # 这个后端支持的调用方协议

[aliases.local-main]
backend = "backend-a"
model = "real-model-id-on-backend"
context_length = 32768                       # 出现在 /v1/models 里
thinking_default = false                     # 调用方没表达偏好时注入 enable_thinking
drop_fields = ["enable_mtp", "output_config.format"]

[aliases.local-main.sampling]                # 请求里没有这个键才补上
temperature = 0.7

[aliases.local-main.reasoning_effort_map]    # 调用方的值 → 这个模型的模板认的值
high = "high"
medium = "high"
none = "off"
```

配置写错会在启动时（或 `check` 时）直接报出原因，例如拼错的键、指向不存在的后端、`local` 被当成普通别名定义。

### 请求改写规则

按这个顺序执行：

1. `model` 换成后端真实 id；
2. 删掉 `drop_fields` 里的字段（调用方给了也删）；
3. 补 `[sampling]` 里请求缺少的键（调用方给了的不动，显式给 `null` 也算给了）；
4. 改写 `reasoning_effort`：表里有的换成表里的值；表外的值删掉，按开/关退化成 `enable_thinking`
   （`none` / `off` / `disabled` / `false` / `0` 为关，其余为开），调用方自己写了 `enable_thinking` 的以它为准；
5. 如果配置了 `thinking_default`，且请求里没有 `enable_thinking` / `reasoning_effort` / `reasoning` /
   `thinking` / `chat_template_kwargs.enable_thinking` 中的任何一个，注入 `enable_thinking`。

### 错误

| 情况 | 状态码 |
|---|---|
| 请求体不是 JSON、缺 `model`、别名的后端不支持该协议 | 400 |
| 未知别名（错误信息里列出可用别名，另附 `available_aliases` 数组） | 404 |
| 连上了后端但中途失败 | 502 |
| 后端连不上（信息里写明别名和后端） | 503 |

连接后端的超时是 3 秒；读取不设总超时（长生成可能要几分钟）。调用方断开时，到后端的请求随之取消。
请求体上限 256 MB。

## 接入调用方

**OpenAI 兼容客户端**：`base_url` 设为 `http://<主机>:4517/v1`，`model` 填别名，API key 随便填。

**Claude Code**：

```bash
ANTHROPIC_BASE_URL="http://127.0.0.1:4517" \
ANTHROPIC_AUTH_TOKEN="local" \
ANTHROPIC_MODEL="local-main" \
ANTHROPIC_DEFAULT_HAIKU_MODEL="local-main" \
CLAUDE_CODE_MAX_CONTEXT_TOKENS="<从 /v1/models 读 context_length>" \
claude
```

`ANTHROPIC_DEFAULT_HAIKU_MODEL`（以及 OPUS / SONNET）也要指向别名，否则后台任务会去找本地没有的模型。

## 部署（macOS launchd）

```bash
bash scripts/install-launchd.sh
```

脚本会构建 release、用 `check` 校验配置、把 [`deploy/bustlepipe.plist.template`](deploy/bustlepipe.plist.template)
渲染到 `~/Library/LaunchAgents/` 并加载，最后等端口起来。登录时自动启动，异常退出时自动拉起。
launchd 标签默认 `com.shiersa.bustlepipe`，可用环境变量 `BUSTLEPIPE_LABEL` 改。

```bash
launchctl kickstart -k gui/$(id -u)/com.shiersa.bustlepipe   # 改了配置或换了二进制后重启
tail -f ~/Library/Logs/bustlepipe/bustlepipe.log              # 看日志
```

日志行示例：

```text
2026-12-08 17:40:53.897 POST /v1/chat/completions model=local alias=local-main backend=backend-a status=200 stream=done 1.111s
```

流式请求在流结束时才写日志，`stream=` 标明结局：`done`、`backend_error` 或 `client_disconnected`。

**日志轮转**：安装脚本同时装一个 launchd 定时任务（标签 `<标签>.logrotate`），每小时运行一次
[`scripts/rotate-log.sh`](scripts/rotate-log.sh)。日志超过 10 MB 时，脚本把内容复制到 `bustlepipe.log.1`
（旧的依次后移，保留 5 份），再把原文件清空。阈值和保留份数可用 `BUSTLEPIPE_LOG_MAX_BYTES`、`BUSTLEPIPE_LOG_KEEP` 调整。
采用复制再清空而不是改名，是因为 launchd 打开日志时用的是追加模式，改名后进程仍会写旧文件。
代价是复制和清空之间写入的极少几行会丢失。

> **安全提示**：默认监听 `0.0.0.0` 且不鉴权，局域网内任何机器都能访问。只在可信网络里使用，
> 或把 `listen` 改成 `127.0.0.1:4517`。

## 换模型

只改 bustlepipe 配置，但模型相关的配置项（`reasoning_effort_map`、`drop_fields`、`sampling`、`context_length`）
要跟着新模型一起改。步骤和逐项核对表见 [`docs/model-swap.md`](docs/model-swap.md)。

## 开发

```bash
cargo fmt --check && cargo clippy -- -D warnings && cargo test   # 闸门：三项全过才算过
bash scripts/smoke.sh                                             # 连正在运行的 bustlepipe + 真实后端冒烟（手动）
```

- 自动化测试全部用测试内起的 mock 后端，不连真实服务、不依赖真实时间。
- `scripts/smoke.sh` 只用别名，可用 `BUSTLEPIPE_URL`、`SMOKE_ALIASES` 指定地址和要测的别名。

代码结构：

| 文件 | 内容 |
|---|---|
| `src/main.rs`、`src/cli.rs` | 入口、命令行解析、`check` 子命令 |
| `src/config.rs` | 配置解析、校验、别名查找 |
| `src/server.rs` | 路由表、`/v1/models` |
| `src/stats.rs` | 运行时统计：处理中的请求数、近一小时请求记录 |
| `src/status.rs` | `GET /status` 接口与 `status` 子命令的排版 |
| `src/proxy.rs` | 转发主流程 |
| `src/rewrite.rs` | 请求改写、响应 `model` 改写 |
| `src/sse.rs` | SSE 逐行改写与逐块转发 |
| `src/errors.rs` | 按协议格式化的错误 |
| `src/log.rs` | 访问日志 |
| `tests/` | 集成测试（`proxy.rs`、`stream.rs`、`models.rs`） |

这个项目也是作者学 Rust 的载体：代码刻意写得直白，少用宏和复杂泛型，关键处的注释解释「为什么」
以及 Rust 特有的地方（所有权、生命周期、async、错误传播）。用到的概念整理在
[`.ai/memory/RUST-NOTES.md`](.ai/memory/RUST-NOTES.md)；设计决策和踩过的坑分别记在
[`.ai/memory/DECISIONS.md`](.ai/memory/DECISIONS.md) 和 [`.ai/memory/PITFALLS.md`](.ai/memory/PITFALLS.md)。

## 已测过的后端

`mlx_vlm.server`（mlx-vlm 的 OpenAI / Anthropic 兼容服务）。其他实现了相同端点的服务理论上可用，但没有测过。

## 许可证

MIT 或 Apache-2.0，任选其一。见 [LICENSE-MIT](LICENSE-MIT)、[LICENSE-APACHE](LICENSE-APACHE)。
