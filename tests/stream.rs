//! SSE 流式：逐块转发不缓冲、model 改写、调用方断开时取消后端请求（验收标准 1）。

mod common;

use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::post;
use futures_util::stream;
use serde_json::json;
use tokio::sync::mpsc;

/// 只用来防止测试卡死；正常通过时不会等到这么久，测试结果不依赖时间。
const GUARD: Duration = Duration::from_secs(10);

/// mock 的共享状态：测试那头握着 Sender，mock 的处理函数取走 Receiver 当响应体。
/// 用 `Mutex<Option<..>>`：处理函数只会被调用一次，用 `take()` 把 Receiver 拿走。
type Slot = Arc<Mutex<Option<mpsc::Receiver<Bytes>>>>;

/// 起一个「测试控制节奏」的 SSE mock 后端，返回 (基础 URL, 往响应体里塞字节的 Sender)。
///
/// 通道容量为 1：测试每 `send` 一块，都要等 mock 把上一块交给网络才能继续。
async fn spawn_controlled_sse_backend() -> (String, mpsc::Sender<Bytes>) {
    let (tx, rx) = mpsc::channel::<Bytes>(1);
    let slot: Slot = Arc::new(Mutex::new(Some(rx)));
    let app = Router::new()
        .route("/v1/chat/completions", post(sse_handler))
        .route("/v1/messages", post(sse_handler))
        .with_state(slot);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), tx)
}

async fn sse_handler(State(slot): State<Slot>) -> impl IntoResponse {
    let rx = slot.lock().unwrap().take().expect("mock 只接一次请求");
    // Receiver → Stream：每次有人要下一块就 recv 一次；Sender 关闭时流结束。
    // 当 bustlepipe 断开到 mock 的连接，这个流（连同 Receiver）被丢弃，
    // 测试那头的 send 就会返回错误——测试用它判断「后端请求已被取消」。
    let body = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|b| (Ok::<Bytes, Infallible>(b), rx))
    });
    (
        [("content-type", "text/event-stream; charset=utf-8")],
        Body::from_stream(body),
    )
}

async fn setup() -> (String, mpsc::Sender<Bytes>) {
    let (mock, tx) = spawn_controlled_sse_backend().await;
    let config = format!(
        r#"
        default_alias = "local-main"

        [backends.mock]
        base_url = "{mock}"
        protocols = ["openai", "anthropic"]

        [aliases.local-main]
        backend = "mock"
        model = "/real/model/path"
        "#
    );
    (common::spawn_bustlepipe(&config).await, tx)
}

/// 发起流式请求，等到响应头为止。
///
/// 流式转发时，后端一发响应头，bustlepipe 就应该立刻转给调用方；
/// 若 bustlepipe 在缓冲整个响应，这里拿不到响应头，由 GUARD 超时让测试失败而不是卡死。
async fn start_stream(url: String, body: &serde_json::Value) -> reqwest::Response {
    tokio::time::timeout(GUARD, reqwest::Client::new().post(url).json(body).send())
        .await
        .expect("等不到响应头：bustlepipe 可能在缓冲整个响应")
        .unwrap()
}

/// 从响应里一块块读，直到累计内容里出现 `needle`，返回累计内容。
async fn read_until(resp: &mut reqwest::Response, buf: &mut String, needle: &str) {
    tokio::time::timeout(GUARD, async {
        while !buf.contains(needle) {
            let chunk = resp
                .chunk()
                .await
                .unwrap()
                .expect("流提前结束，没等到预期内容");
            buf.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    })
    .await
    .unwrap_or_else(|_| panic!("等不到 `{needle}`：bustlepipe 可能在缓冲。已收到：{buf}"));
}

fn bytes(s: &str) -> Bytes {
    Bytes::from(s.to_string())
}

#[tokio::test]
async fn openai_stream_is_forwarded_chunk_by_chunk_with_model_rewritten() {
    let (base, tx) = setup().await;
    let mut resp = start_stream(
        format!("{base}/v1/chat/completions"),
        &json!({"model": "local", "stream": true, "messages": []}),
    )
    .await;
    assert_eq!(resp.status(), 200);
    assert!(
        resp.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );

    let mut got = String::new();

    // 第一块：后端还没结束，调用方就必须已经收到它（不缓冲）。
    tx.send(bytes(
        "data: {\"id\":\"c1\",\"model\":\"/real/model/path\",\"choices\":[{\"delta\":{\"content\":\"1\"}}]}\n\n",
    ))
    .await
    .unwrap();
    read_until(&mut resp, &mut got, "\"content\":\"1\"").await;

    // 第二块故意从 JSON 中间拆成两次发送。
    tx.send(bytes("data: {\"id\":\"c1\",\"model\":\"/real/mo"))
        .await
        .unwrap();
    tx.send(bytes(
        "del/path\",\"choices\":[{\"delta\":{\"content\":\"2\"}}]}\n\n",
    ))
    .await
    .unwrap();
    read_until(&mut resp, &mut got, "\"content\":\"2\"").await;

    tx.send(bytes("data: [DONE]\n\n")).await.unwrap();
    drop(tx); // 关闭 Sender → mock 的流结束 → bustlepipe 的流也结束
    while let Some(chunk) = resp.chunk().await.unwrap() {
        got.push_str(std::str::from_utf8(&chunk).unwrap());
    }

    assert_eq!(
        got,
        "data: {\"id\":\"c1\",\"model\":\"local\",\"choices\":[{\"delta\":{\"content\":\"1\"}}]}\n\n\
         data: {\"id\":\"c1\",\"model\":\"local\",\"choices\":[{\"delta\":{\"content\":\"2\"}}]}\n\n\
         data: [DONE]\n\n"
    );
    assert!(!got.contains("/real/model/path"), "后端真实 id 不应泄漏");
}

#[tokio::test]
async fn anthropic_stream_rewrites_message_start_and_keeps_events() {
    let (base, tx) = setup().await;
    let mut resp = start_stream(
        format!("{base}/v1/messages?beta=true"),
        &json!({"model": "local-main", "stream": true, "max_tokens": 10, "messages": []}),
    )
    .await;
    assert_eq!(resp.status(), 200);

    let mut got = String::new();
    tx.send(bytes(
        "event: message_start\r\n\
         data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"model\":\"/real/model/path\",\"content\":[]}}\r\n\r\n",
    ))
    .await
    .unwrap();
    read_until(&mut resp, &mut got, "message_start\"").await;

    let delta = "event: content_block_delta\r\n\
                 data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\r\n\r\n";
    tx.send(bytes(delta)).await.unwrap();
    tx.send(bytes(
        "event: message_stop\r\ndata: {\"type\":\"message_stop\"}\r\n\r\n",
    ))
    .await
    .unwrap();
    drop(tx);
    while let Some(chunk) = resp.chunk().await.unwrap() {
        got.push_str(std::str::from_utf8(&chunk).unwrap());
    }

    let expected = format!(
        "event: message_start\r\n\
         data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m1\",\"model\":\"local-main\",\"content\":[]}}}}\r\n\r\n\
         {delta}\
         event: message_stop\r\ndata: {{\"type\":\"message_stop\"}}\r\n\r\n"
    );
    assert_eq!(got, expected);
}

#[tokio::test]
async fn client_disconnect_cancels_backend_stream() {
    let (base, tx) = setup().await;
    let mut resp = start_stream(
        format!("{base}/v1/chat/completions"),
        &json!({"model": "local", "stream": true, "messages": []}),
    )
    .await;
    let mut got = String::new();
    tx.send(bytes("data: {\"model\":\"x\",\"n\":0}\n\n"))
        .await
        .unwrap();
    read_until(&mut resp, &mut got, "\"n\":0").await;

    // 调用方断开。
    drop(resp);

    // 后端继续往外吐。bustlepipe 应当丢弃到后端的连接，mock 的流随之被丢弃，
    // 之后 send 就会失败。若 bustlepipe 没有取消，mock 会一直被读下去，send 永远成功，最终超时失败。
    let cancelled = tokio::time::timeout(GUARD, async {
        let mut n = 1u64;
        loop {
            let chunk = bytes(&format!("data: {{\"model\":\"x\",\"n\":{n}}}\n\n"));
            if tx.send(chunk).await.is_err() {
                return n;
            }
            n += 1;
        }
    })
    .await;
    assert!(cancelled.is_ok(), "调用方断开后，到后端的请求没有被取消");
}

/// 读 bustlepipe 的 `/status`。
async fn status(base: &str) -> serde_json::Value {
    reqwest::get(format!("{base}/status"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

/// 流式响应还在往外流的时候算「正在处理」；流完之后归零，并记成一次正常结束的请求。
#[tokio::test]
async fn in_flight_counts_open_stream_until_it_ends() {
    let (base, tx) = setup().await;
    assert_eq!(status(&base).await["in_flight"], 0);

    let mut resp = start_stream(
        format!("{base}/v1/chat/completions"),
        &json!({"model": "local", "stream": true, "messages": []}),
    )
    .await;
    tx.send(bytes("data: {\"model\":\"/real/model/path\",\"n\":1}\n\n"))
        .await
        .unwrap();
    let mut buf = String::new();
    read_until(&mut resp, &mut buf, "\"n\":1").await;

    // 流还开着：处理函数早已返回，但请求没结束。
    let s = status(&base).await;
    assert_eq!(s["in_flight"], 1);
    assert_eq!(s["requests"]["total"], 0, "流没结束，还不算完成的请求");

    // 后端结束流，调用方读到结尾。
    drop(tx);
    tokio::time::timeout(GUARD, async {
        while resp.chunk().await.unwrap().is_some() {}
    })
    .await
    .expect("等不到流结束");

    // 调用方读到结尾和 bustlepipe 收尾（丢弃流的状态）之间没有先后保证，所以反复查到归零为止；
    // 每次查询都是一次真实的 HTTP 往返，不靠 sleep 等时间。GUARD 只防卡死。
    let s = tokio::time::timeout(GUARD, async {
        loop {
            let s = status(&base).await;
            if s["in_flight"] == 0 {
                return s;
            }
        }
    })
    .await
    .expect("流结束后 in_flight 没有归零");
    assert_eq!(s["requests"]["total"], 1);
    assert_eq!(s["requests"]["stream_broken"], 0);
    assert_eq!(s["last_request"]["stream"], "done");
    assert_eq!(s["last_request"]["alias"], "local-main");
}
