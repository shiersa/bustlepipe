# 换模型检查清单

把某个别名换到另一个模型或后端时，调用方不用改，只改 bustlepipe 配置。
但「模型相关」的配置项要跟着新模型一起换，漏了通常表现为后端 500 或行为悄悄变了。

## 步骤

1. **改别名的 `backend` / `model`**：`model` 填新后端 `GET /v1/models` 里列出的真实 id。
2. **逐项核对模型相关配置**（见下表），对照新模型的文件和新后端的启动参数改。
3. **校验**：`target/release/bustlepipe check`，看摘要里别名指向是否正确。
4. **重启**：`launchctl kickstart -k gui/$(id -u)/<launchd 标签>`。
5. **冒烟**：`SMOKE_ALIASES="<改过的别名>" bash scripts/smoke.sh`，必须全部通过；
   重点看「reasoning_effort 常见取值都不报错」和思考开/关的 token 数。
6. **（可选）用真实调用方走一遍**，例如 Claude Code 入口做一次带工具调用的对话，然后看访问日志里
   `backend=` 是否是新后端、有没有 5xx。

## 跟着模型走的配置项

| 配置项 | 去哪里查 | 漏改的后果 |
|---|---|---|
| `context_length` | 模型 `config.json`（`max_position_embeddings` 等）；再按内存打折 | 调用方按错误的窗口决定何时压缩上下文 |
| `reasoning_effort_map` | 模型聊天模板（`chat_template.jinja` / `tokenizer_config.json`）里允许的 `reasoning_effort` 取值 | 调用方传了模板不认识的值 → 后端 500（DECISIONS D-12） |
| `drop_fields` | 后端启动参数和模型能力：例如开了投机解码（草稿模型）的后端不支持结构化输出，要剔除 `output_config.format`、`response_format`；没有 MTP 权重的模型剔除 `enable_mtp` | 后端 500，或字段被静默接受但不生效（DECISIONS D-13） |
| `[sampling]` | 模型 `generation_config.json` 或模型卡的推荐值 | 后端用库默认值（可能是贪心解码） |
| `thinking_default` | **不跟模型走**，它是别名的含义（这个用途默认思考与否），换模型时保持不变 | — |

## 注意

- 新后端的思考开关写法如果和现有后端不同（不认 `enable_thinking`、不认调用方的 `reasoning_effort` / `thinking`），
  现有改写不够用，按 DECISIONS D-10 的复议条件另行处理，不要靠猜测配置。
- 同时挂多个大模型容易超出统一内存，换模型前先确认内存预算，必要时先停掉旧后端。
