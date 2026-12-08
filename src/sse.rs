//! SSE（Server-Sent Events）流式响应的逐块转发与 model 改写。
//!
//! SSE 是纯文本、按行组织的协议：
//!
//! ```text
//! event: message_start
//! data: {"type":"message_start","message":{"model":"..."}}
//!
//! data: {"choices":[...],"model":"..."}
//!
//! data: [DONE]
//! ```
//!
//! 网络上收到的字节块和行边界不对齐：一行 JSON 可能被拆成两块到达。
//! 所以只把「还没收到换行的最后半行」暂存起来，完整的行改写后立刻发出去，
//! 绝不等整个响应结束——这就是「逐块转发、不缓冲」在实现上的含义。

use axum::body::{Body, Bytes};
use futures_util::stream;
use serde_json::Value;

use crate::log::RequestLog;
use crate::rewrite::replace_model;

/// 按行改写 SSE 文本的状态机。
pub struct SseRewriter {
    alias: String,
    /// 收到了但还没遇到换行的字节（最多一行）。
    pending: Vec<u8>,
}

impl SseRewriter {
    pub fn new(alias: &str) -> SseRewriter {
        SseRewriter {
            alias: alias.to_string(),
            pending: Vec::new(),
        }
    }

    /// 喂进一块字节，返回其中所有完整行改写后的结果（可能为空）。
    pub fn push(&mut self, chunk: &[u8]) -> Bytes {
        self.pending.extend_from_slice(chunk);
        // 找最后一个换行；之前的都是完整行，之后的留着等下一块。
        let Some(last_newline) = self.pending.iter().rposition(|&b| b == b'\n') else {
            return Bytes::new();
        };
        // `drain(..=i)` 把前 i+1 个字节从 pending 里移出来（pending 只剩半行）。
        let complete: Vec<u8> = self.pending.drain(..=last_newline).collect();
        let mut out = Vec::with_capacity(complete.len());
        // split_inclusive 保留每行末尾的 '\n'。
        for line in complete.split_inclusive(|&b| b == b'\n') {
            self.rewrite_line(line, &mut out);
        }
        Bytes::from(out)
    }

    /// 流结束时调用：吐出最后没有换行结尾的半行（若有）。
    pub fn finish(&mut self) -> Bytes {
        let rest = std::mem::take(&mut self.pending);
        let mut out = Vec::with_capacity(rest.len());
        if !rest.is_empty() {
            self.rewrite_line(&rest, &mut out);
        }
        Bytes::from(out)
    }

    /// 改写一行（含可能的行尾 `\r\n` / `\n`），结果追加到 `out`。
    /// 只处理 `data:` 行里是 JSON 且带 model 的情况；其余字节原样拷贝。
    fn rewrite_line(&self, line: &[u8], out: &mut Vec<u8>) {
        // 把行拆成「内容」和「行尾」，改写后行尾原样接回去（兼容 \r\n）。
        let content_len = line
            .iter()
            .rposition(|&b| b != b'\n' && b != b'\r')
            .map_or(0, |i| i + 1);
        let (content, ending) = line.split_at(content_len);

        if let Some(rewritten) = self.rewrite_data_line(content) {
            out.extend_from_slice(&rewritten);
        } else {
            out.extend_from_slice(content);
        }
        out.extend_from_slice(ending);
    }

    /// 如果是 `data: {...带 model 的 JSON...}`，返回改写后的整行；否则 None。
    fn rewrite_data_line(&self, content: &[u8]) -> Option<Vec<u8>> {
        let payload = content.strip_prefix(b"data:")?;
        // SSE 规定冒号后的一个空格不算内容；记下有没有，改写后照原样放回。
        let (prefix, json_bytes): (&[u8], &[u8]) = match payload.strip_prefix(b" ") {
            Some(rest) => (b"data: ", rest),
            None => (b"data:", payload),
        };
        // `.ok()?`：解析失败（如 `[DONE]`）就返回 None，这行原样转发。
        let mut value: Value = serde_json::from_slice(json_bytes).ok()?;
        if !replace_model(&mut value, &self.alias) {
            return None;
        }
        let mut line = prefix.to_vec();
        line.extend_from_slice(
            &serde_json::to_vec(&value).expect("serializing a JSON Value cannot fail"),
        );
        Some(line)
    }
}

/// 读后端流时用的状态：后端响应、改写器、是否已经结束，以及结束时要写的日志。
struct StreamState {
    upstream: reqwest::Response,
    rewriter: SseRewriter,
    finished: bool,
    log: RequestLog,
    status: u16,
    /// 流的结局。初始值是「调用方断开」：如果流没走到正常结束或后端出错就被丢弃了，
    /// 那只可能是调用方断开、axum 丢弃了响应体。
    outcome: &'static str,
}

/// `Drop` 是 Rust 的析构钩子：值被丢弃时自动调用。
/// 不管流是正常结束、后端出错还是调用方断开，状态最终都会被丢弃一次，所以日志恰好写一行。
impl Drop for StreamState {
    fn drop(&mut self) {
        self.log.write(self.status, Some(self.outcome));
    }
}

/// 把后端的 SSE 响应包装成「边读边改写边发」的响应体。
///
/// `stream::unfold(初始状态, 闭包)`：每当 axum 要下一块数据，就调用一次闭包；
/// 闭包返回 `Some((这一块, 新状态))` 继续，返回 `None` 表示流结束。
/// 这样整个读循环就是一个普通的值（Stream），不需要 `tokio::spawn` 后台任务。
///
/// 取消：调用方断开时，axum 丢弃响应体 → 丢弃这个 Stream → 丢弃里面的 `upstream`
/// （reqwest 响应）→ 到后端的连接关闭，后端就知道该停了。全靠所有权自动发生。
pub fn rewrite_stream(
    upstream: reqwest::Response,
    alias: &str,
    log: RequestLog,
    status: u16,
) -> Body {
    let state = StreamState {
        upstream,
        rewriter: SseRewriter::new(alias),
        finished: false,
        log,
        status,
        outcome: "client_disconnected",
    };
    let stream = stream::unfold(state, |mut state| async move {
        if state.finished {
            return None;
        }
        loop {
            // `chunk()` 等后端的下一块数据；后端停顿（比如在思考）时这里就停着等，不占线程。
            match state.upstream.chunk().await {
                Ok(Some(bytes)) => {
                    let out = state.rewriter.push(&bytes);
                    // 这块里还没有完整的一行：不发空块，接着读。
                    if !out.is_empty() {
                        return Some((Ok(out), state));
                    }
                }
                Ok(None) => {
                    // 后端正常结束：把最后的半行（若有）发出去，下次调用返回 None。
                    state.finished = true;
                    state.outcome = "done";
                    let out = state.rewriter.finish();
                    if out.is_empty() {
                        return None;
                    }
                    return Some((Ok(out), state));
                }
                Err(e) => {
                    // 后端中途出错：把错误交给 axum，它会中止这个响应（调用方看到连接中断）。
                    // 此时响应头早已发出，没法再改成 502。
                    state.finished = true;
                    state.outcome = "backend_error";
                    return Some((Err(e), state));
                }
            }
        }
    });
    Body::from_stream(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_all(chunks: &[&str]) -> String {
        let mut r = SseRewriter::new("local");
        let mut out = Vec::new();
        for c in chunks {
            out.extend_from_slice(&r.push(c.as_bytes()));
        }
        out.extend_from_slice(&r.finish());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn rewrites_openai_chunk() {
        let out = push_all(&["data: {\"id\":\"1\",\"model\":\"real\",\"x\":1}\n\n"]);
        assert_eq!(out, "data: {\"id\":\"1\",\"model\":\"local\",\"x\":1}\n\n");
    }

    #[test]
    fn line_split_across_chunks_is_reassembled() {
        let out = push_all(&["data: {\"mod", "el\":\"real\"}", "\n\ndata: [DONE]\n\n"]);
        assert_eq!(out, "data: {\"model\":\"local\"}\n\ndata: [DONE]\n\n");
    }

    #[test]
    fn partial_line_is_held_back_until_newline() {
        let mut r = SseRewriter::new("local");
        assert!(r.push(b"data: {\"model\":\"re").is_empty());
        assert_eq!(&r.push(b"al\"}\n")[..], b"data: {\"model\":\"local\"}\n");
    }

    #[test]
    fn complete_lines_are_emitted_immediately() {
        let mut r = SseRewriter::new("local");
        // 第一行完整、第二行半截：第一行要立刻出来，不等第二行。
        let out = r.push(b": comment\ndata: {\"mo");
        assert_eq!(&out[..], b": comment\n");
    }

    #[test]
    fn anthropic_events_rewrite_only_message_start() {
        let input = "event: message_start\n\
                     data: {\"type\":\"message_start\",\"message\":{\"id\":\"m\",\"model\":\"real\"}}\n\n\
                     event: content_block_delta\n\
                     data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"hi\"}}\n\n";
        let expected = input.replace("\"model\":\"real\"", "\"model\":\"local\"");
        assert_eq!(push_all(&[input]), expected);
    }

    #[test]
    fn crlf_and_no_space_after_colon_are_preserved() {
        let out = push_all(&["data:{\"model\":\"real\"}\r\n\r\n"]);
        assert_eq!(out, "data:{\"model\":\"local\"}\r\n\r\n");
    }

    #[test]
    fn non_json_and_other_lines_pass_through_byte_for_byte() {
        let input = "retry: 1000\nid: 7\ndata: [DONE]\ndata: not json {\n\n";
        assert_eq!(push_all(&[input]), input);
    }

    #[test]
    fn trailing_line_without_newline_is_flushed_on_finish() {
        let out = push_all(&["data: {\"model\":\"real\"}"]);
        assert_eq!(out, "data: {\"model\":\"local\"}");
    }
}
