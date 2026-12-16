//! Anthropic Messages API adapter (`POST /v1/messages`, streamed).
//!
//! There is no official Rust SDK, so this speaks the HTTP API directly. Notes on
//! the current models (Claude Opus 5.5 is the default):
//! - Thinking is always on and can't be turned off; `output_config.effort` is the
//!   control. The clock asks short questions, so it asks for `low` effort.
//! - Thinking blocks must go back unchanged within a tool loop, so the whole
//!   assistant turn is returned as [`Chunk::Blocks`] and replayed from
//!   [`Message::blocks`].
//! - A safety decline ends with `stop_reason: "refusal"` ([`StopReason::Refusal`]).
//!   Models that support it get server-side fallbacks (`fallbacks: "default"`),
//!   so a decline is retried on another model inside the same request.

use crate::openai::check_resp;
use crate::{
    Capabilities, Chunk, ChunkStream, Message, Provider, Role, StopReason, ToolCall, ToolSpec,
};
use anyhow::Context;
use futures::{stream, StreamExt};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

pub const DEFAULT_BASE: &str = "https://api.anthropic.com/v1";
const API_VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// Room for the (hidden) thinking as well as the reply.
const MAX_TOKENS: u32 = 64_000;
/// Clock questions are short; `low` keeps replies quick and cheap.
const EFFORT: &str = "low";

pub struct Anthropic {
    /// Includes `/v1`, no trailing slash.
    base: String,
    key: String,
    client: reqwest::Client,
}

impl Anthropic {
    pub fn new(key: impl Into<String>) -> anyhow::Result<Self> {
        Self::with_base(DEFAULT_BASE, key)
    }

    pub fn with_base(base_v1: &str, key: impl Into<String>) -> anyhow::Result<Self> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("smart-clock/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            base: base_v1.trim_end_matches('/').into(),
            key: key.into(),
            client,
        })
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{path}", self.base))
            .header("x-api-key", &self.key)
            .header("anthropic-version", API_VERSION)
    }
}

/// Models that accept `output_config.effort`.
fn supports_effort(model: &str) -> bool {
    [
        "claude-opus-5",
        "claude-opus-4-5",
        "claude-opus-4-6",
        "claude-opus-4-7",
        "claude-opus-4-8",
        "claude-sonnet-5",
        "claude-sonnet-4-6",
        "claude-haiku-5",
        "claude-fable-",
        "claude-mythos-",
    ]
    .iter()
    .any(|p| model.starts_with(p))
}

/// Models that take server-side refusal fallbacks (`fallbacks: "default"`).
fn supports_fallbacks(model: &str) -> bool {
    [
        "claude-opus-5-5",
        "claude-opus-5",
        "claude-sonnet-5-5",
        "claude-fable-5-2",
        "claude-fable-5-1",
        "claude-mythos-5-2",
        "claude-mythos-5-1",
    ]
    .contains(&model)
}

// ---------------------------------------------------------------------------
// Request body

fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

/// Content blocks for one message, in the Messages API's shape.
fn message_blocks(m: &Message) -> Vec<Value> {
    match m.role {
        Role::System => vec![],
        Role::User => {
            if m.content.trim().is_empty() {
                vec![]
            } else {
                vec![text_block(&m.content)]
            }
        }
        Role::Assistant => {
            if let Some(Value::Array(blocks)) = &m.blocks {
                return blocks.clone();
            }
            let mut out = Vec::new();
            if !m.content.trim().is_empty() {
                out.push(text_block(&m.content));
            }
            out.extend(m.tool_calls.iter().map(
                |c| json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": c.args }),
            ));
            out
        }
        Role::Tool => vec![json!({
            "type": "tool_result",
            "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": m.content,
        })],
    }
}

pub(crate) fn request_body(model: &str, messages: &[Message], tools: &[ToolSpec]) -> Value {
    let system: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == Role::System)
        .map(|m| m.content.as_str())
        .collect();

    // Tool results go in a user turn; turns of the same role are merged.
    let mut turns: Vec<(&str, Vec<Value>)> = Vec::new();
    for m in messages {
        let role = match m.role {
            Role::System => continue,
            Role::User | Role::Tool => "user",
            Role::Assistant => "assistant",
        };
        let blocks = message_blocks(m);
        if blocks.is_empty() {
            continue;
        }
        match turns.last_mut() {
            Some((r, b)) if *r == role => b.extend(blocks),
            _ => turns.push((role, blocks)),
        }
    }
    // The conversation must start with the user and end with the user (no prefill).
    while turns.first().is_some_and(|(r, _)| *r == "assistant") {
        turns.remove(0);
    }
    while turns.last().is_some_and(|(r, _)| *r == "assistant") {
        turns.pop();
    }

    let mut body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "stream": true,
        "messages": turns
            .into_iter()
            .map(|(role, content)| json!({ "role": role, "content": content }))
            .collect::<Vec<_>>(),
    });
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if !tools.is_empty() {
        body["tools"] = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                    "eager_input_streaming": true,
                })
            })
            .collect();
    }
    if supports_effort(model) {
        body["output_config"] = json!({ "effort": EFFORT });
    }
    if supports_fallbacks(model) {
        body["fallbacks"] = json!("default");
    }
    body
}

// ---------------------------------------------------------------------------
// Streaming response

/// Folds stream events into [`Chunk`]s. Text streams as it arrives; tool calls
/// and the full content blocks are emitted when the message ends.
#[derive(Default)]
pub(crate) struct Accum {
    blocks: BTreeMap<u64, Value>,
    /// Tool-call input JSON as it streams in, by block index.
    json: BTreeMap<u64, String>,
    stop: Option<String>,
    finished: bool,
}

fn append(block: &mut Value, field: &str, piece: &str) {
    let cur = block[field].as_str().unwrap_or_default().to_string();
    block[field] = Value::String(cur + piece);
}

impl Accum {
    pub(crate) fn feed(&mut self, v: &Value) -> anyhow::Result<Vec<Chunk>> {
        let mut out = Vec::new();
        let idx = v["index"].as_u64().unwrap_or(0);
        match v["type"].as_str().unwrap_or_default() {
            "error" => {
                let e = &v["error"];
                anyhow::bail!(
                    "{}: {}",
                    e["type"].as_str().unwrap_or("error"),
                    e["message"].as_str().unwrap_or("unknown error")
                );
            }
            "content_block_start" => {
                let block = v["content_block"].clone();
                if block["type"] == "tool_use" {
                    self.json.insert(idx, String::new());
                }
                if let Some(t) = block["text"].as_str().filter(|t| !t.is_empty()) {
                    out.push(Chunk::Text(t.to_string()));
                }
                self.blocks.insert(idx, block);
            }
            "content_block_delta" => {
                let d = &v["delta"];
                let Some(block) = self.blocks.get_mut(&idx) else {
                    return Ok(out);
                };
                match d["type"].as_str().unwrap_or_default() {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or_default();
                        append(block, "text", t);
                        if !t.is_empty() {
                            out.push(Chunk::Text(t.to_string()));
                        }
                    }
                    "input_json_delta" => {
                        let piece = d["partial_json"].as_str().unwrap_or_default();
                        self.json.entry(idx).or_default().push_str(piece);
                    }
                    "thinking_delta" => append(
                        block,
                        "thinking",
                        d["thinking"].as_str().unwrap_or_default(),
                    ),
                    "signature_delta" => {
                        block["signature"] = d["signature"].clone();
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                if let (Some(raw), Some(block)) =
                    (self.json.remove(&idx), self.blocks.get_mut(&idx))
                {
                    // Eager input streaming: the API doesn't validate the JSON, so we do.
                    block["input"] = if raw.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(&raw).unwrap_or_else(|e| {
                            tracing::warn!("tool call has invalid JSON input: {e}");
                            json!({})
                        })
                    };
                }
            }
            "message_delta" => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.stop = Some(r.to_string());
                }
            }
            "message_stop" => out.extend(self.finish()),
            _ => {} // message_start, ping, and anything new
        }
        Ok(out)
    }

    /// End the turn: emit tool calls, the content blocks and `Done` (idempotent).
    pub(crate) fn finish(&mut self) -> Vec<Chunk> {
        if self.finished {
            return vec![];
        }
        self.finished = true;
        let mut blocks: Vec<Value> = std::mem::take(&mut self.blocks).into_values().collect();

        // After a mid-output fallback, the declined model's thinking and tool calls
        // before the last `fallback` block must not be sent back (or run).
        if let Some(cut) = blocks.iter().rposition(|b| b["type"] == "fallback") {
            let mut i = 0;
            blocks.retain(|b| {
                let keep = i >= cut || matches!(b["type"].as_str(), Some("text" | "fallback"));
                i += 1;
                keep
            });
        }

        let stop = match self.stop.as_deref() {
            Some("end_turn" | "stop_sequence") => StopReason::EndTurn,
            Some("tool_use") => StopReason::ToolUse,
            Some("max_tokens") => StopReason::MaxTokens,
            Some("refusal") => StopReason::Refusal,
            _ => StopReason::Other,
        };
        let mut out = Vec::new();
        // A cut-off or declined turn may hold half-written calls; don't run them.
        if stop == StopReason::ToolUse {
            out.extend(blocks.iter().filter(|b| b["type"] == "tool_use").map(|b| {
                Chunk::ToolCall(ToolCall {
                    id: b["id"].as_str().unwrap_or_default().to_string(),
                    name: b["name"].as_str().unwrap_or_default().to_string(),
                    args: b["input"].clone(),
                })
            }));
        }
        out.push(Chunk::Blocks(Value::Array(blocks)));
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
            return; // `event:` lines and blanks; the data carries its own type
        };
        match serde_json::from_str::<Value>(payload)
            .context("bad stream event")
            .and_then(|v| self.acc.feed(&v))
        {
            Ok(chunks) => {
                if self.acc.finished {
                    self.ended = true;
                }
                self.queue.extend(chunks.into_iter().map(Ok));
            }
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
                        s.queue
                            .push_back(Err(anyhow::anyhow!("the reply stream ended early")));
                        s.ended = true;
                    }
                }
            }
        }
    })
    .boxed()
}

#[async_trait::async_trait]
impl Provider for Anthropic {
    fn id(&self) -> &str {
        "anthropic"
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
        let mut req = self.request(reqwest::Method::POST, "/messages");
        if supports_fallbacks(model) {
            req = req.header("anthropic-beta", FALLBACK_BETA);
        }
        let resp = req
            .json(&request_body(model, messages, tools))
            .send()
            .await
            .with_context(|| format!("can't reach {}", self.base))?;
        Ok(sse_stream(check_resp(resp).await?))
    }

    async fn test(&self) -> anyhow::Result<()> {
        self.models().await.map(|_| ())
    }

    async fn models(&self) -> anyhow::Result<Vec<String>> {
        let resp = self
            .request(reqwest::Method::GET, "/models?limit=100")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .with_context(|| format!("can't reach {}", self.base))?;
        let v: Value = check_resp(resp).await?.json().await?;
        Ok(v["data"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| m["id"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(events: &[Value]) -> Vec<Chunk> {
        let mut acc = Accum::default();
        let mut out = Vec::new();
        for e in events {
            out.extend(acc.feed(e).unwrap());
        }
        out
    }

    #[test]
    fn text_stream_with_thinking() {
        let out = feed_all(&[
            json!({"type":"message_start","message":{"id":"msg_1"}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"It's "}}),
            json!({"type":"ping"}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"sunny."}}),
            json!({"type":"content_block_stop","index":1}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            json!({"type":"message_stop"}),
        ]);
        assert_eq!(
            out,
            [
                Chunk::Text("It's ".into()),
                Chunk::Text("sunny.".into()),
                Chunk::Blocks(json!([
                    {"type":"thinking","thinking":"","signature":"sig"},
                    {"type":"text","text":"It's sunny."}
                ])),
                Chunk::Done(StopReason::EndTurn),
            ]
        );
    }

    #[test]
    fn tool_call_in_pieces() {
        let out = feed_all(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"set_timer","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"minu"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"tes\": 5}"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
            json!({"type":"message_stop"}),
        ]);
        assert_eq!(
            out[0],
            Chunk::ToolCall(ToolCall {
                id: "toolu_1".into(),
                name: "set_timer".into(),
                args: json!({"minutes": 5}),
            })
        );
        assert_eq!(
            out[1],
            Chunk::Blocks(json!([
                {"type":"tool_use","id":"toolu_1","name":"set_timer","input":{"minutes":5}}
            ]))
        );
        assert_eq!(out[2], Chunk::Done(StopReason::ToolUse));
    }

    #[test]
    fn cut_off_tool_call_is_not_run() {
        let out = feed_all(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"t","name":"add_alarm","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"time\":"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"max_tokens"}}),
            json!({"type":"message_stop"}),
        ]);
        assert!(!out.iter().any(|c| matches!(c, Chunk::ToolCall(_))));
        assert_eq!(out.last(), Some(&Chunk::Done(StopReason::MaxTokens)));
    }

    #[test]
    fn refusal_and_errors() {
        let out = feed_all(&[
            json!({"type":"message_delta","delta":{"stop_reason":"refusal"}}),
            json!({"type":"message_stop"}),
        ]);
        assert_eq!(out.last(), Some(&Chunk::Done(StopReason::Refusal)));
        let mut acc = Accum::default();
        let err = acc
            .feed(
                &json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
            )
            .unwrap_err();
        assert!(err.to_string().contains("Overloaded"));
    }

    #[test]
    fn fallback_drops_declined_thinking_and_calls() {
        let out = feed_all(&[
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":"a"}}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":"Sure"}}),
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"x","name":"set_timer","input":{}}}),
            json!({"type":"content_block_stop","index":2}),
            json!({"type":"content_block_start","index":3,"content_block":{"type":"fallback","from":{"model":"a"},"to":{"model":"b"}}}),
            json!({"type":"content_block_start","index":4,"content_block":{"type":"thinking","thinking":"","signature":"b"}}),
            json!({"type":"content_block_start","index":5,"content_block":{"type":"text","text":" thing."}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
            json!({"type":"message_stop"}),
        ]);
        let Chunk::Blocks(Value::Array(blocks)) = &out[out.len() - 2] else {
            panic!("no blocks: {out:?}");
        };
        let types: Vec<&str> = blocks.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(types, ["text", "fallback", "thinking", "text"]);
    }

    #[test]
    fn request_shape() {
        let blocks = json!([
            {"type":"thinking","thinking":"","signature":"sig"},
            {"type":"tool_use","id":"toolu_1","name":"set_timer","input":{"minutes":5}}
        ]);
        let msgs = [
            Message::system("be brief"),
            Message::assistant("left over", vec![]), // dropped: can't lead
            Message::user("timer 5 min"),
            Message::assistant(
                "",
                vec![ToolCall {
                    id: "toolu_1".into(),
                    name: "set_timer".into(),
                    args: json!({"minutes": 5}),
                }],
            )
            .with_blocks(Some(blocks.clone())),
            Message::tool_result("toolu_1", "started"),
        ];
        let tools = [ToolSpec {
            name: "set_timer".into(),
            description: "Start a timer".into(),
            parameters: json!({"type":"object","properties":{"minutes":{"type":"number"}}}),
        }];
        let body = request_body("claude-opus-5-5", &msgs, &tools);
        assert_eq!(body["system"], "be brief");
        assert_eq!(body["stream"], true);
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(body["fallbacks"], "default");
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[0]["role"], "user");
        assert_eq!(m[1]["content"], blocks); // replayed unchanged
        assert_eq!(m[2]["content"][0]["type"], "tool_result");
        assert_eq!(m[2]["content"][0]["tool_use_id"], "toolu_1");
        assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(body["tools"][0]["eager_input_streaming"], true);

        // Two tool results in a row share one user turn; old models get no effort.
        let msgs = [
            Message::user("q"),
            Message::assistant("", vec![]),
            Message::tool_result("a", "1"),
            Message::tool_result("b", "2"),
        ];
        let body = request_body("claude-haiku-4-5", &msgs, &[]);
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0]["content"].as_array().unwrap().len(), 3);
        assert!(body.get("output_config").is_none());
        assert!(body.get("fallbacks").is_none());
        assert!(body.get("tools").is_none());
    }

    /// Live check against the real API (costs a few cents):
    /// `ANTHROPIC_API_KEY=... cargo test -p ai live_anthropic -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_anthropic() {
        let key = std::env::var("ANTHROPIC_API_KEY").expect("ANTHROPIC_API_KEY");
        let model = std::env::var("ANTHROPIC_MODEL").unwrap_or_else(|_| "claude-opus-5-5".into());
        let p = Anthropic::new(key).unwrap();
        p.test().await.unwrap();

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

        // Second round: replay the blocks with the tool result.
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
