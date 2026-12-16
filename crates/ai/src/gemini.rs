//! Google Gemini adapter (Generative Language API, `v1beta`, streamed over SSE).
//!
//! There is no official Rust SDK, so this speaks the REST API directly:
//! `POST /v1beta/models/{model}:streamGenerateContent?alt=sse`, key in the
//! `x-goog-api-key` header (kept out of the URL so it can't end up in logs).
//! - Each SSE event is a whole `GenerateContentResponse` with new parts.
//! - Gemini 3 and later attach `thoughtSignature`s to parts and need them back
//!   unchanged within a function-calling loop, so the model's parts are returned
//!   as [`Chunk::Blocks`] and replayed from [`Message::blocks`].
//! - Tools are declared with `parametersJsonSchema` (plain JSON Schema).
//! - Gemini 3 and later take `thinkingConfig.thinkingLevel`; it's `LOW` here
//!   because clock questions are short.

use crate::openai::check_resp;
use crate::{
    Capabilities, Chunk, ChunkStream, Message, Provider, Role, StopReason, ToolCall, ToolSpec,
};
use anyhow::Context;
use futures::{stream, StreamExt};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Duration;

pub const DEFAULT_BASE: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const DEFAULT_MODEL: &str = "gemini-4-hydrogen";
const MAX_TOKENS: u32 = 32_000;
const THINKING_LEVEL: &str = "LOW";
/// Waits before each retry when Gemini is busy or rate-limited.
#[cfg(not(test))]
const RETRY_AFTER: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(3)];
#[cfg(test)]
const RETRY_AFTER: [Duration; 2] = [Duration::from_millis(10), Duration::from_millis(10)];

/// Plain words for "busy" and "rate-limited", which still fail after the retries.
fn busy_notice(status: u16) -> Option<&'static str> {
    match status {
        503 => {
            Some("Gemini is busy right now (Google reports high demand). Try again in a minute.")
        }
        429 => Some(
            "Gemini's request limit was reached for now. Try again in a minute; \
             free keys also have a daily limit.",
        ),
        _ => None,
    }
}

pub struct Gemini {
    /// Includes `/v1beta`, no trailing slash.
    base: String,
    key: String,
    client: reqwest::Client,
}

impl Gemini {
    pub fn new(key: impl Into<String>) -> anyhow::Result<Self> {
        Self::with_base(DEFAULT_BASE, key)
    }

    pub fn with_base(base: &str, key: impl Into<String>) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("smart-clock/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            base: base.trim_end_matches('/').into(),
            key: key.into(),
            client,
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.base))
            .header("x-goog-api-key", &self.key)
    }
}

/// `thinkingLevel` is for Gemini 3 and later; earlier models reject it.
fn supports_thinking_level(model: &str) -> bool {
    let m = model.trim_start_matches("models/");
    m.starts_with("gemini-3") || m.starts_with("gemini-4")
}

// ---------------------------------------------------------------------------
// Request body

pub(crate) fn request_body(model: &str, messages: &[Message], tools: &[ToolSpec]) -> Value {
    let system: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.as_str())
        .collect();

    // A function response needs the call's name; its id is sent only if Gemini gave one.
    let mut call_names: HashMap<&str, &str> = HashMap::new();
    let mut real_ids: HashSet<String> = HashSet::new();
    for m in messages.iter().filter(|m| m.role == Role::Assistant) {
        for c in &m.tool_calls {
            call_names.insert(&c.id, &c.name);
        }
        if let Some(Value::Array(parts)) = &m.blocks {
            real_ids.extend(
                parts
                    .iter()
                    .filter_map(|p| p["functionCall"]["id"].as_str().map(String::from)),
            );
        }
    }

    let mut turns: Vec<(&str, Vec<Value>)> = Vec::new();
    for m in messages {
        let (role, parts): (&str, Vec<Value>) = match m.role {
            Role::System => continue,
            Role::User if m.content.trim().is_empty() => continue,
            Role::User => ("user", vec![json!({ "text": m.content })]),
            Role::Assistant => {
                let parts = match &m.blocks {
                    Some(Value::Array(parts)) => parts.clone(),
                    _ => {
                        let mut parts = Vec::new();
                        if !m.content.trim().is_empty() {
                            parts.push(json!({ "text": m.content }));
                        }
                        parts.extend(m.tool_calls.iter().map(
                            |c| json!({ "functionCall": { "name": c.name, "args": c.args } }),
                        ));
                        parts
                    }
                };
                ("model", parts)
            }
            Role::Tool => {
                let id = m.tool_call_id.clone().unwrap_or_default();
                let name = call_names.get(id.as_str()).copied().unwrap_or_default();
                let mut resp = json!({ "name": name, "response": { "result": m.content } });
                if real_ids.contains(&id) {
                    resp["id"] = json!(id);
                }
                ("user", vec![json!({ "functionResponse": resp })])
            }
        };
        if parts.is_empty() {
            continue;
        }
        match turns.last_mut() {
            Some((r, p)) if *r == role => p.extend(parts),
            _ => turns.push((role, parts)),
        }
    }
    while turns.first().is_some_and(|(r, _)| *r == "model") {
        turns.remove(0);
    }
    while turns.last().is_some_and(|(r, _)| *r == "model") {
        turns.pop();
    }

    let mut generation = json!({ "maxOutputTokens": MAX_TOKENS });
    if supports_thinking_level(model) {
        generation["thinkingConfig"] = json!({ "thinkingLevel": THINKING_LEVEL });
    }
    let mut body = json!({
        "contents": turns
            .into_iter()
            .map(|(role, parts)| json!({ "role": role, "parts": parts }))
            .collect::<Vec<_>>(),
        "generationConfig": generation,
    });
    if !system.is_empty() {
        body["systemInstruction"] = json!({ "parts": [{ "text": system.join("\n\n") }] });
    }
    if !tools.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": tools
                .iter()
                .map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "parametersJsonSchema": t.parameters,
                }))
                .collect::<Vec<_>>(),
        }]);
    }
    body
}

// ---------------------------------------------------------------------------
// Streaming response

/// Folds stream events into [`Chunk`]s: text as it arrives; function calls and
/// the model's parts when the stream ends.
#[derive(Default)]
pub(crate) struct Accum {
    parts: Vec<Value>,
    finish: Option<String>,
    blocked: bool,
    finished: bool,
}

impl Accum {
    pub(crate) fn feed(&mut self, v: &Value) -> anyhow::Result<Vec<Chunk>> {
        if let Some(err) = v.get("error") {
            anyhow::bail!(
                "{}: {}",
                err["status"].as_str().unwrap_or("error"),
                err["message"].as_str().unwrap_or("unknown error")
            );
        }
        let mut out = Vec::new();
        if v["promptFeedback"]["blockReason"].is_string() {
            self.blocked = true;
        }
        let Some(cand) = v["candidates"].get(0) else {
            return Ok(out);
        };
        if let Some(parts) = cand["content"]["parts"].as_array() {
            for p in parts {
                let is_thought = p["thought"].as_bool().unwrap_or(false);
                if let Some(t) = p["text"].as_str().filter(|t| !t.is_empty() && !is_thought) {
                    out.push(Chunk::Text(t.to_string()));
                }
                self.parts.push(p.clone());
            }
        }
        if let Some(r) = cand["finishReason"].as_str() {
            self.finish = Some(r.to_string());
        }
        Ok(out)
    }

    /// End the turn: emit function calls, the parts and `Done` (idempotent).
    pub(crate) fn finish(&mut self) -> Vec<Chunk> {
        if self.finished {
            return vec![];
        }
        self.finished = true;
        let parts = std::mem::take(&mut self.parts);
        let calls: Vec<ToolCall> = parts
            .iter()
            .filter(|p| p["functionCall"].is_object())
            .enumerate()
            .map(|(i, p)| {
                let fc = &p["functionCall"];
                ToolCall {
                    id: fc["id"]
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| format!("call_{i}")),
                    name: fc["name"].as_str().unwrap_or_default().to_string(),
                    args: if fc["args"].is_object() {
                        fc["args"].clone()
                    } else {
                        json!({})
                    },
                }
            })
            .collect();
        let stop = if self.blocked {
            StopReason::Refusal
        } else {
            match self.finish.as_deref() {
                Some("STOP") | None if !calls.is_empty() => StopReason::ToolUse,
                Some("STOP") => StopReason::EndTurn,
                Some("MAX_TOKENS") => StopReason::MaxTokens,
                Some(
                    "SAFETY"
                    | "RECITATION"
                    | "BLOCKLIST"
                    | "PROHIBITED_CONTENT"
                    | "SPII"
                    | "IMAGE_SAFETY"
                    | "IMAGE_PROHIBITED_CONTENT",
                ) => StopReason::Refusal,
                _ => StopReason::Other,
            }
        };
        let mut out = Vec::new();
        // Only a turn that finished normally gets its calls run.
        if stop == StopReason::ToolUse {
            out.extend(calls.into_iter().map(Chunk::ToolCall));
        }
        out.push(Chunk::Blocks(Value::Array(parts)));
        out.push(Chunk::Done(stop));
        out
    }
}

struct SseState {
    body: futures::stream::BoxStream<'static, reqwest::Result<bytes::Bytes>>,
    buf: Vec<u8>,
    acc: Accum,
    queue: VecDeque<anyhow::Result<Chunk>>,
    ended: bool,
}

impl SseState {
    fn line(&mut self, raw: &[u8]) {
        let line = String::from_utf8_lossy(raw);
        let Some(payload) = line.trim().strip_prefix("data:").map(str::trim) else {
            return;
        };
        match serde_json::from_str::<Value>(payload)
            .context("bad stream event")
            .and_then(|v| self.acc.feed(&v))
        {
            Ok(chunks) => self.queue.extend(chunks.into_iter().map(Ok)),
            Err(e) => {
                self.queue.push_back(Err(e));
                self.ended = true;
            }
        }
    }

    fn drain(&mut self, final_flush: bool) {
        while !self.ended {
            let Some(nl) = self.buf.iter().position(|b| *b == b'\n') else {
                break;
            };
            let raw: Vec<u8> = self.buf.drain(..=nl).collect();
            self.line(&raw);
        }
        if final_flush && !self.ended && !self.buf.is_empty() {
            let raw = std::mem::take(&mut self.buf);
            self.line(&raw);
        }
    }
}

fn sse_stream(resp: reqwest::Response) -> ChunkStream {
    let state = SseState {
        body: resp.bytes_stream().boxed(),
        buf: Vec::new(),
        acc: Accum::default(),
        queue: VecDeque::new(),
        ended: false,
    };
    stream::unfold(state, |mut s| async move {
        loop {
            if let Some(c) = s.queue.pop_front() {
                return Some((c, s));
            }
            if s.ended {
                return None;
            }
            match s.body.next().await {
                Some(Ok(bytes)) => {
                    s.buf.extend_from_slice(&bytes);
                    s.drain(false);
                }
                Some(Err(e)) => {
                    s.queue
                        .push_back(Err(anyhow::Error::new(e).context("stream interrupted")));
                    s.ended = true;
                }
                None => {
                    s.drain(true);
                    if !s.ended {
                        // Gemini has no end-of-stream event: the body just ends.
                        if s.acc.finish.is_none() && !s.acc.blocked {
                            s.queue
                                .push_back(Err(anyhow::anyhow!("the reply stream ended early")));
                        } else {
                            s.queue.extend(s.acc.finish().into_iter().map(Ok));
                        }
                        s.ended = true;
                    }
                }
            }
        }
    })
    .boxed()
}

#[async_trait::async_trait]
impl Provider for Gemini {
    fn id(&self) -> &str {
        "gemini"
    }

    fn capabilities(&self, _model: &str) -> Capabilities {
        Capabilities {
            tools: true,
            streaming: true,
            vision: true,
            local: false,
        }
    }

    async fn chat(
        &self,
        model: &str,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> anyhow::Result<ChunkStream> {
        let model = model.trim_start_matches("models/");
        let body = request_body(model, messages, tools);
        // Busy (503) and rate-limited (429) replies are usually brief: try again
        // a couple of times before giving up.
        let mut waits = RETRY_AFTER.iter();
        loop {
            let resp = self
                .request(
                    reqwest::Method::POST,
                    &format!("/models/{model}:streamGenerateContent?alt=sse"),
                )
                .json(&body)
                .send()
                .await
                .with_context(|| format!("can't reach {}", self.base))?;
            let status = resp.status().as_u16();
            if matches!(status, 429 | 503) {
                if let Some(wait) = waits.next() {
                    tracing::info!("Gemini answered {status}; trying again in {wait:?}");
                    tokio::time::sleep(*wait).await;
                    continue;
                }
            }
            return match check_resp(resp).await {
                Ok(resp) => Ok(sse_stream(resp)),
                Err(e) => Err(busy_notice(status).map_or(e, anyhow::Error::msg)),
            };
        }
    }

    async fn test(&self) -> anyhow::Result<()> {
        self.models().await.map(|_| ())
    }

    async fn models(&self) -> anyhow::Result<Vec<String>> {
        let resp = self
            .request(reqwest::Method::GET, "/models?pageSize=1000")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .with_context(|| format!("can't reach {}", self.base))?;
        let v: Value = check_resp(resp).await?.json().await?;
        Ok(v["models"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|m| {
                        m["supportedGenerationMethods"]
                            .as_array()
                            .is_none_or(|g| g.iter().any(|x| x == "generateContent"))
                    })
                    .filter_map(|m| {
                        m["name"]
                            .as_str()
                            .map(|n| n.trim_start_matches("models/").to_string())
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A local server that answers each request with the next canned response.
    async fn serve(responses: Vec<(u16, String)>) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for (status, body) in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                // Read the headers and the JSON body before answering.
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = sock.read(&mut buf).await.unwrap();
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if req.len() >= end + 4 + len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let kind = if status == 200 {
                    "text/event-stream"
                } else {
                    "application/json"
                };
                let head = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                sock.write_all(head.as_bytes()).await.unwrap();
                sock.write_all(body.as_bytes()).await.unwrap();
            }
        });
        format!("http://{addr}")
    }

    fn busy() -> (u16, String) {
        (
            503,
            json!({"error":{"code":503,"message":"high demand","status":"UNAVAILABLE"}})
                .to_string(),
        )
    }

    #[tokio::test]
    async fn busy_replies_are_retried() {
        use futures::StreamExt;
        let reply = json!({"candidates":[{"content":{"role":"model","parts":[{"text":"hi"}]},"finishReason":"STOP"}]});
        let base = serve(vec![busy(), busy(), (200, format!("data: {reply}\n\n"))]).await;
        let g = Gemini::with_base(&base, "k").unwrap();
        let stream = g
            .chat("gemini-x", &[Message::user("hello")], &[])
            .await
            .unwrap();
        let chunks: Vec<_> = stream.collect().await;
        assert!(
            matches!(&chunks[0], Ok(Chunk::Text(t)) if t == "hi"),
            "{chunks:?}"
        );
    }

    #[tokio::test]
    async fn still_busy_says_so_plainly() {
        let base = serve(vec![busy(), busy(), busy()]).await;
        let g = Gemini::with_base(&base, "k").unwrap();
        let err = g
            .chat("gemini-x", &[Message::user("hello")], &[])
            .await
            .err()
            .unwrap();
        assert!(err.to_string().starts_with("Gemini is busy"), "{err}");
    }

    fn feed_all(events: &[Value]) -> Vec<Chunk> {
        let mut acc = Accum::default();
        let mut out = Vec::new();
        for e in events {
            out.extend(acc.feed(e).unwrap());
        }
        out.extend(acc.finish());
        out
    }

    #[test]
    fn text_stream_skips_thoughts() {
        let out = feed_all(&[
            json!({"candidates":[{"content":{"role":"model","parts":[{"text":"pondering","thought":true}]}}]}),
            json!({"candidates":[{"content":{"role":"model","parts":[{"text":"It's ","thoughtSignature":"sig"}]}}]}),
            json!({"candidates":[{"content":{"role":"model","parts":[{"text":"sunny."}]},"finishReason":"STOP"}]}),
        ]);
        assert_eq!(out[0], Chunk::Text("It's ".into()));
        assert_eq!(out[1], Chunk::Text("sunny.".into()));
        let Chunk::Blocks(Value::Array(parts)) = &out[2] else {
            panic!("{out:?}")
        };
        assert_eq!(parts.len(), 3); // replayed as received, signature included
        assert_eq!(parts[1]["thoughtSignature"], "sig");
        assert_eq!(out[3], Chunk::Done(StopReason::EndTurn));
    }

    #[test]
    fn function_call() {
        let out = feed_all(&[json!({"candidates":[{"content":{"role":"model","parts":[
            {"functionCall":{"name":"set_timer","args":{"minutes":5},"id":"fc1"},"thoughtSignature":"s"}
        ]},"finishReason":"STOP"}]})]);
        assert_eq!(
            out[0],
            Chunk::ToolCall(ToolCall {
                id: "fc1".into(),
                name: "set_timer".into(),
                args: json!({"minutes": 5}),
            })
        );
        assert_eq!(out.last(), Some(&Chunk::Done(StopReason::ToolUse)));

        // No id from the model: one is made up, and not sent back.
        let out = feed_all(&[json!({"candidates":[{"content":{"parts":[
            {"functionCall":{"name":"get_weather","args":{}}}
        ]},"finishReason":"STOP"}]})]);
        assert!(matches!(&out[0], Chunk::ToolCall(c) if c.id == "call_0"));
    }

    #[test]
    fn refusals_cutoffs_and_errors() {
        let out = feed_all(&[json!({"promptFeedback":{"blockReason":"SAFETY"}})]);
        assert_eq!(out.last(), Some(&Chunk::Done(StopReason::Refusal)));
        let out =
            feed_all(&[json!({"candidates":[{"content":{"parts":[]},"finishReason":"SAFETY"}]})]);
        assert_eq!(out.last(), Some(&Chunk::Done(StopReason::Refusal)));
        let out = feed_all(&[json!({"candidates":[{"content":{"parts":[
            {"functionCall":{"name":"add_alarm","args":{}}}
        ]},"finishReason":"MAX_TOKENS"}]})]);
        assert!(!out.iter().any(|c| matches!(c, Chunk::ToolCall(_))));
        let mut acc = Accum::default();
        assert!(acc
            .feed(&json!({"error":{"code":429,"message":"Quota exceeded","status":"RESOURCE_EXHAUSTED"}}))
            .is_err());
    }

    #[test]
    fn request_shape() {
        let parts = json!([
            {"functionCall":{"name":"set_timer","args":{"minutes":5},"id":"fc1"},"thoughtSignature":"s"},
            {"functionCall":{"name":"get_weather","args":{}}}
        ]);
        let msgs = [
            Message::system("be brief"),
            Message::user("timer 5 min and weather"),
            Message::assistant(
                "",
                vec![
                    ToolCall {
                        id: "fc1".into(),
                        name: "set_timer".into(),
                        args: json!({"minutes": 5}),
                    },
                    ToolCall {
                        id: "call_1".into(),
                        name: "get_weather".into(),
                        args: json!({}),
                    },
                ],
            )
            .with_blocks(Some(parts.clone())),
            Message::tool_result("fc1", "started"),
            Message::tool_result("call_1", "sunny"),
        ];
        let tools = [ToolSpec {
            name: "set_timer".into(),
            description: "Start a timer".into(),
            parameters: json!({"type":"object","properties":{"minutes":{"type":"number"}}}),
        }];
        let body = request_body("gemini-4-hydrogen", &msgs, &tools);
        assert_eq!(body["systemInstruction"]["parts"][0]["text"], "be brief");
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
        let c = body["contents"].as_array().unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(c[1]["role"], "model");
        assert_eq!(c[1]["parts"], parts); // replayed unchanged
        let responses = c[2]["parts"].as_array().unwrap();
        assert_eq!(responses.len(), 2); // both results in one user turn
        assert_eq!(responses[0]["functionResponse"]["name"], "set_timer");
        assert_eq!(responses[0]["functionResponse"]["id"], "fc1");
        assert_eq!(
            responses[0]["functionResponse"]["response"]["result"],
            "started"
        );
        assert_eq!(responses[1]["functionResponse"]["name"], "get_weather");
        assert!(responses[1]["functionResponse"].get("id").is_none());
        let decl = &body["tools"][0]["functionDeclarations"][0];
        assert_eq!(decl["name"], "set_timer");
        assert_eq!(decl["parametersJsonSchema"]["type"], "object");

        let body = request_body("gemini-2.5-flash", &msgs[..2], &[]);
        assert!(body["generationConfig"].get("thinkingConfig").is_none());
        assert!(body.get("tools").is_none());
    }

    /// Live check against the real API:
    /// `GEMINI_API_KEY=... cargo test -p ai live_gemini -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_gemini() {
        let key = std::env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY");
        let model = std::env::var("GEMINI_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
        let p = Gemini::new(key).unwrap();
        let models = p.models().await.unwrap();
        println!("models: {models:?}");

        let tools = [ToolSpec {
            name: "set_timer".into(),
            description: "Start a countdown timer.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"minutes": {"type": "number"}},
                "required": ["minutes"]
            }),
        }];
        let mut msgs = vec![Message::user(
            "Start a 5 minute timer for the pasta, please.",
        )];
        let mut s = p.chat(&model, &msgs, &tools).await.unwrap();
        let (mut calls, mut blocks) = (Vec::new(), None);
        while let Some(c) = s.next().await {
            match c.unwrap() {
                Chunk::ToolCall(tc) => calls.push(tc),
                Chunk::Blocks(b) => blocks = Some(b),
                _ => {}
            }
        }
        println!("tool calls: {calls:?}");
        assert_eq!(calls.first().map(|c| c.name.as_str()), Some("set_timer"));

        msgs.push(Message::assistant("", calls.clone()).with_blocks(blocks));
        msgs.push(Message::tool_result(
            calls[0].id.clone(),
            "Timer started: 5 minutes.",
        ));
        let mut s = p.chat(&model, &msgs, &tools).await.unwrap();
        let mut text = String::new();
        while let Some(c) = s.next().await {
            if let Chunk::Text(t) = c.unwrap() {
                text.push_str(&t);
            }
        }
        println!("reply: {text}");
        assert!(!text.is_empty());
    }
}
