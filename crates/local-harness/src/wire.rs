//! Streaming clients for the two chat wires local runtimes speak: OpenAI
//! `/chat/completions` (Ollama, LM Studio, vLLM, SGLang, OpenRouter) and Anthropic
//! `/v1/messages` (Ollama 0.14+, LM Studio 0.4.1+, oMLX, the Anthropic API).
//!
//! Requests are built as deterministic JSON (sorted keys) from an append-only message list, so
//! earlier messages serialize to the same bytes on every call and the server's KV prefix
//! cache keeps hitting.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{Value, json};

use crate::HarnessError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireKind {
    OpenAi,
    Anthropic,
    /// Ollama's native `/api/chat`. Unlike its OpenAI-compatible endpoint, it honours
    /// `options.num_ctx` (otherwise the context stays at 4096 tokens and long prompts are cut).
    Ollama,
}

/// Context window asked of Ollama when nothing else is configured: big enough for the system
/// prompt, tools, repo map and a working history, small enough for a 16 GB machine.
pub const DEFAULT_NUM_CTX: u32 = 32768;

#[derive(Debug, Clone)]
pub struct Endpoint {
    /// OpenAI wire: ends in `/v1` (e.g. `http://127.0.0.1:11434/v1`). Anthropic wire: the
    /// server root; a trailing `/v1` is accepted and stripped.
    pub base_url: String,
    pub model: String,
    pub wire: WireKind,
    pub api_key: Option<String>,
    /// Context window requested from Ollama. `None` means [`DEFAULT_NUM_CTX`].
    pub num_ctx: Option<u32>,
    pub max_tokens: u32,
    /// Longest silence tolerated while a response streams.
    pub idle_timeout: Duration,
}

impl Endpoint {
    pub fn is_ollama(&self) -> bool {
        self.base_url.contains(":11434")
    }

    fn root(&self) -> &str {
        let b = self.base_url.trim_end_matches('/');
        b.strip_suffix("/v1").unwrap_or(b)
    }

    fn chat_url(&self) -> String {
        match self.wire {
            WireKind::OpenAi => format!("{}/chat/completions", self.base_url.trim_end_matches('/')),
            WireKind::Anthropic => format!("{}/v1/messages", self.root()),
            WireKind::Ollama => format!("{}/api/chat", self.root()),
        }
    }

    pub(crate) fn models_url(&self) -> String {
        format!("{}/v1/models", self.root())
    }
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema of the arguments.
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawCall {
    pub id: String,
    pub name: String,
    /// Argument text exactly as the model produced it (may be malformed JSON).
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    User(String),
    /// `text` is the raw model output, `<think>` blocks included.
    Assistant {
        text: String,
        calls: Vec<ToolCallRecord>,
    },
    Tool {
        call_id: String,
        /// Needed by Ollama, which matches results by tool name instead of id.
        name: String,
        content: String,
    },
}

/// A tool call as stored in the history: arguments are already valid JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallRecord {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Prompt tokens the server reported as cache hits (0 when it does not say).
    pub cached_tokens: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    /// Raw text; reasoning delivered in a separate field is folded in as `<think>…</think>`.
    pub text: String,
    pub calls: Vec<RawCall>,
    pub usage: Usage,
}

fn tools_json(wire: WireKind, tools: &[ToolSpec]) -> Value {
    let mut sorted: Vec<&ToolSpec> = tools.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    Value::Array(
        sorted
            .into_iter()
            .map(|t| match wire {
                WireKind::OpenAi | WireKind::Ollama => json!({
                    "type": "function",
                    "function": { "name": t.name, "description": t.description, "parameters": t.parameters }
                }),
                WireKind::Anthropic => json!({
                    "name": t.name, "description": t.description, "input_schema": t.parameters
                }),
            })
            .collect(),
    )
}

fn messages_json(wire: WireKind, system: &str, msgs: &[Msg]) -> Vec<Value> {
    let mut out = Vec::new();
    if wire != WireKind::Anthropic {
        out.push(json!({ "role": "system", "content": system }));
    }
    for m in msgs {
        out.push(match (wire, m) {
            (_, Msg::User(t)) => json!({ "role": "user", "content": t }),
            (WireKind::OpenAi, Msg::Assistant { text, calls }) => {
                let mut v = json!({ "role": "assistant", "content": text });
                if !calls.is_empty() {
                    v["tool_calls"] = calls
                        .iter()
                        .map(|c| {
                            json!({
                                "id": c.id, "type": "function",
                                "function": { "name": c.name, "arguments": c.args.to_string() }
                            })
                        })
                        .collect();
                }
                v
            }
            (WireKind::Ollama, Msg::Assistant { text, calls }) => {
                let mut v = json!({ "role": "assistant", "content": text });
                if !calls.is_empty() {
                    v["tool_calls"] = calls
                        .iter()
                        .map(|c| json!({ "function": { "name": c.name, "arguments": c.args } }))
                        .collect();
                }
                v
            }
            (WireKind::Ollama, Msg::Tool { name, content, .. }) => {
                json!({ "role": "tool", "tool_name": name, "content": content })
            }
            (
                WireKind::OpenAi,
                Msg::Tool {
                    call_id, content, ..
                },
            ) => {
                json!({ "role": "tool", "tool_call_id": call_id, "content": content })
            }
            (WireKind::Anthropic, Msg::Assistant { text, calls }) => {
                let mut blocks = Vec::new();
                if !text.is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                blocks.extend(calls.iter().map(|c| {
                    json!({
                        "type": "tool_use", "id": c.id, "name": c.name, "input": c.args
                    })
                }));
                json!({ "role": "assistant", "content": blocks })
            }
            (
                WireKind::Anthropic,
                Msg::Tool {
                    call_id, content, ..
                },
            ) => json!({
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": call_id, "content": content }]
            }),
        });
    }
    // Anthropic requires alternating roles: merge consecutive tool results into one user turn.
    if wire == WireKind::Anthropic {
        let mut merged: Vec<Value> = Vec::new();
        for m in out {
            let both_results = |a: &Value, b: &Value| {
                a["role"] == "user"
                    && b["role"] == "user"
                    && a["content"].is_array()
                    && b["content"].is_array()
            };
            match merged.last_mut() {
                Some(last) if both_results(last, &m) => {
                    if let (Some(dst), Some(src)) =
                        (last["content"].as_array_mut(), m["content"].as_array())
                    {
                        dst.extend(src.iter().cloned());
                    }
                }
                _ => merged.push(m),
            }
        }
        return merged;
    }
    out
}

pub fn build_request(ep: &Endpoint, system: &str, tools: &[ToolSpec], msgs: &[Msg]) -> Value {
    let mut body = json!({
        "model": ep.model,
        "stream": true,
        "messages": messages_json(ep.wire, system, msgs),
    });
    if !tools.is_empty() {
        body["tools"] = tools_json(ep.wire, tools);
    }
    match ep.wire {
        WireKind::OpenAi => body["stream_options"] = json!({ "include_usage": true }),
        WireKind::Ollama => {}
        WireKind::Anthropic => {
            body["system"] = json!(system);
            body["max_tokens"] = json!(ep.max_tokens);
        }
    }
    if ep.is_ollama() || ep.wire == WireKind::Ollama || ep.num_ctx.is_some() {
        body["options"] = json!({ "num_ctx": ep.num_ctx.unwrap_or(DEFAULT_NUM_CTX) });
    }
    body
}

/// Splits a byte stream into server-sent events, tolerating chunk boundaries anywhere.
#[derive(Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    data: Vec<String>,
}

impl SseDecoder {
    /// Returns the `data` payload of every event completed by `chunk`.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(self.data.join("\n"));
                    self.data.clear();
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                self.data.push(d.strip_prefix(' ').unwrap_or(d).to_string());
            }
        }
        events
    }
}

/// Splits a byte stream into lines of newline-delimited JSON (Ollama's streaming format).
#[derive(Default)]
pub struct NdjsonDecoder {
    buf: Vec<u8>,
}

impl NdjsonDecoder {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let mut lines = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let raw: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&raw).trim().to_string();
            if !line.is_empty() {
                lines.push(line);
            }
        }
        lines
    }
}

/// Folds streamed chunks into one [`Reply`].
#[derive(Default)]
pub struct Accumulator {
    text: String,
    reasoning: String,
    calls: BTreeMap<usize, RawCall>,
    usage: Usage,
}

impl Accumulator {
    pub fn feed_openai(&mut self, v: &Value) -> Result<(), HarnessError> {
        if let Some(err) = v.get("error") {
            return Err(HarnessError::Model(
                err["message"]
                    .as_str()
                    .unwrap_or(&err.to_string())
                    .to_string(),
            ));
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.usage.input_tokens = u["prompt_tokens"]
                .as_u64()
                .unwrap_or(self.usage.input_tokens);
            self.usage.output_tokens = u["completion_tokens"]
                .as_u64()
                .unwrap_or(self.usage.output_tokens);
            self.usage.cached_tokens = u["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(self.usage.cached_tokens);
        }
        let delta = &v["choices"][0]["delta"];
        if let Some(t) = delta["content"].as_str() {
            self.text.push_str(t);
        }
        for key in ["reasoning_content", "reasoning"] {
            if let Some(t) = delta[key].as_str() {
                self.reasoning.push_str(t);
            }
        }
        for tc in delta["tool_calls"].as_array().into_iter().flatten() {
            let idx = tc["index"].as_u64().unwrap_or(0) as usize;
            let call = self.calls.entry(idx).or_insert_with(|| RawCall {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
            if let Some(id) = tc["id"].as_str().filter(|s| !s.is_empty()) {
                call.id = id.to_string();
            }
            if let Some(n) = tc["function"]["name"].as_str() {
                call.name.push_str(n);
            }
            if let Some(a) = tc["function"]["arguments"].as_str() {
                call.arguments.push_str(a);
            }
        }
        Ok(())
    }

    pub fn feed_ollama(&mut self, v: &Value) -> Result<(), HarnessError> {
        if let Some(err) = v.get("error") {
            return Err(HarnessError::Model(
                err.as_str().unwrap_or("model error").to_string(),
            ));
        }
        let m = &v["message"];
        if let Some(t) = m["content"].as_str() {
            self.text.push_str(t);
        }
        if let Some(t) = m["thinking"].as_str() {
            self.reasoning.push_str(t);
        }
        for tc in m["tool_calls"].as_array().into_iter().flatten() {
            let f = &tc["function"];
            // Ollama sends arguments as an object; keep strings as-is so repair can handle them.
            let arguments = match &f["arguments"] {
                Value::String(s) => s.clone(),
                Value::Null => "{}".to_string(),
                other => other.to_string(),
            };
            let idx = self.calls.len();
            self.calls.insert(
                idx,
                RawCall {
                    id: String::new(),
                    name: f["name"].as_str().unwrap_or_default().to_string(),
                    arguments,
                },
            );
        }
        if v["done"] == true {
            self.usage.input_tokens = v["prompt_eval_count"].as_u64().unwrap_or(0);
            self.usage.output_tokens = v["eval_count"].as_u64().unwrap_or(0);
        }
        Ok(())
    }

    pub fn feed_anthropic(&mut self, v: &Value) -> Result<(), HarnessError> {
        let idx = v["index"].as_u64().unwrap_or(0) as usize;
        match v["type"].as_str() {
            Some("error") => {
                return Err(HarnessError::Model(
                    v["error"]["message"]
                        .as_str()
                        .unwrap_or("model error")
                        .to_string(),
                ));
            }
            Some("message_start") => {
                let u = &v["message"]["usage"];
                self.usage.input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
                self.usage.cached_tokens = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
            }
            Some("message_delta") => {
                self.usage.output_tokens = v["usage"]["output_tokens"]
                    .as_u64()
                    .unwrap_or(self.usage.output_tokens);
            }
            Some("content_block_start") => {
                let b = &v["content_block"];
                if b["type"] == "tool_use" {
                    self.calls.insert(
                        idx,
                        RawCall {
                            id: b["id"].as_str().unwrap_or_default().to_string(),
                            name: b["name"].as_str().unwrap_or_default().to_string(),
                            arguments: String::new(),
                        },
                    );
                }
            }
            Some("content_block_delta") => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text_delta") => self.text.push_str(d["text"].as_str().unwrap_or("")),
                    Some("thinking_delta") => self
                        .reasoning
                        .push_str(d["thinking"].as_str().unwrap_or("")),
                    Some("input_json_delta") => {
                        if let Some(c) = self.calls.get_mut(&idx) {
                            c.arguments
                                .push_str(d["partial_json"].as_str().unwrap_or(""));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn finish(self) -> Reply {
        let text = if self.reasoning.is_empty() {
            self.text
        } else {
            format!(
                "<think>\n{}\n</think>\n{}",
                self.reasoning.trim(),
                self.text
            )
        };
        let mut calls: Vec<RawCall> = self.calls.into_values().collect();
        for (i, c) in calls.iter_mut().enumerate() {
            if c.id.is_empty() {
                c.id = format!("call_{i}");
            }
        }
        Reply {
            text,
            calls,
            usage: self.usage,
        }
    }
}

pub struct WireClient {
    http: reqwest::Client,
    pub endpoint: Endpoint,
}

impl WireClient {
    pub fn new(endpoint: Endpoint) -> Result<Self, HarnessError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| HarnessError::Http(e.to_string()))?;
        Ok(Self { http, endpoint })
    }

    fn authorize(&self, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match (&self.endpoint.api_key, self.endpoint.wire) {
            (Some(k), WireKind::OpenAi | WireKind::Ollama) => rb.bearer_auth(k),
            (Some(k), WireKind::Anthropic) => rb
                .header("x-api-key", k)
                .header("anthropic-version", "2023-06-01"),
            (None, WireKind::Anthropic) => rb.header("anthropic-version", "2023-06-01"),
            (None, WireKind::OpenAi | WireKind::Ollama) => rb,
        }
    }

    /// Id of the first model the server lists, for zero-config setups.
    pub async fn first_model(&self) -> Result<String, HarnessError> {
        let url = match self.endpoint.wire {
            WireKind::OpenAi => format!("{}/models", self.endpoint.base_url.trim_end_matches('/')),
            WireKind::Anthropic | WireKind::Ollama => self.endpoint.models_url(),
        };
        let res = self
            .authorize(self.http.get(&url))
            .send()
            .await
            .map_err(|e| HarnessError::Http(format!("{url}: {e}")))?;
        let v: Value = res
            .json()
            .await
            .map_err(|e| HarnessError::Decode(e.to_string()))?;
        v["data"][0]["id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| {
                HarnessError::Config(format!(
                    "{url} lists no models; load one or set ANVIL_LOCAL_MODEL"
                ))
            })
    }

    pub async fn complete(
        &self,
        system: &str,
        tools: &[ToolSpec],
        msgs: &[Msg],
    ) -> Result<Reply, HarnessError> {
        let body = build_request(&self.endpoint, system, tools, msgs);
        let url = self.endpoint.chat_url();
        let res = self
            .authorize(self.http.post(&url))
            .json(&body)
            .send()
            .await
            .map_err(|e| HarnessError::Http(format!("cannot reach {url}: {e}")))?;
        let status = res.status();
        if !status.is_success() {
            let text = res.text().await.unwrap_or_default();
            return Err(HarnessError::Status(
                status.as_u16(),
                text.chars().take(500).collect(),
            ));
        }
        let mut stream = res.bytes_stream();
        let (mut sse, mut nd, mut acc) = (
            SseDecoder::default(),
            NdjsonDecoder::default(),
            Accumulator::default(),
        );
        loop {
            let next = tokio::time::timeout(self.endpoint.idle_timeout, stream.next())
                .await
                .map_err(|_| {
                    HarnessError::Http(format!(
                        "no data from {url} for {:?}",
                        self.endpoint.idle_timeout
                    ))
                })?;
            let Some(chunk) = next else { break };
            let chunk = chunk.map_err(|e| HarnessError::Http(e.to_string()))?;
            let items = if self.endpoint.wire == WireKind::Ollama {
                nd.feed(&chunk)
            } else {
                sse.feed(&chunk)
            };
            for data in items {
                if data.trim() == "[DONE]" {
                    continue;
                }
                let v: Value = serde_json::from_str(&data)
                    .map_err(|e| HarnessError::Decode(format!("{e}: {data}")))?;
                match self.endpoint.wire {
                    WireKind::OpenAi => acc.feed_openai(&v)?,
                    WireKind::Anthropic => acc.feed_anthropic(&v)?,
                    WireKind::Ollama => acc.feed_ollama(&v)?,
                }
            }
        }
        Ok(acc.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(wire: WireKind, base: &str) -> Endpoint {
        Endpoint {
            base_url: base.into(),
            model: "m".into(),
            wire,
            api_key: None,
            num_ctx: None,
            max_tokens: 4096,
            idle_timeout: Duration::from_secs(5),
        }
    }

    fn spec(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: "d".into(),
            parameters: json!({"type":"object"}),
        }
    }

    #[test]
    fn urls_follow_each_wire_convention() {
        assert_eq!(
            ep(WireKind::OpenAi, "http://h:1234/v1/").chat_url(),
            "http://h:1234/v1/chat/completions"
        );
        assert_eq!(
            ep(WireKind::Anthropic, "http://h:11434").chat_url(),
            "http://h:11434/v1/messages"
        );
        assert_eq!(
            ep(WireKind::Anthropic, "http://h:11434/v1").chat_url(),
            "http://h:11434/v1/messages"
        );
    }

    #[test]
    fn tools_are_sorted_and_ollama_gets_num_ctx() {
        let tools = [spec("write_file"), spec("finish_task"), spec("read_file")];
        let body = build_request(
            &ep(WireKind::OpenAi, "http://127.0.0.1:11434/v1"),
            "sys",
            &tools,
            &[],
        );
        let names: Vec<_> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["finish_task", "read_file", "write_file"]);
        assert_eq!(body["options"]["num_ctx"], DEFAULT_NUM_CTX);
        let mut custom = ep(WireKind::OpenAi, "http://127.0.0.1:11434/v1");
        custom.num_ctx = Some(8192);
        assert_eq!(
            build_request(&custom, "s", &[], &[])["options"]["num_ctx"],
            8192
        );
        assert!(
            build_request(&ep(WireKind::OpenAi, "http://h:1234/v1"), "s", &[], &[])
                .get("options")
                .is_none()
        );
    }

    #[test]
    fn history_serializes_identically_when_appended_to() {
        let call = ToolCallRecord {
            id: "c1".into(),
            name: "read_file".into(),
            args: json!({"path":"a.rs"}),
        };
        let mut msgs = vec![
            Msg::User("task".into()),
            Msg::Assistant {
                text: "<think>x</think>".into(),
                calls: vec![call],
            },
            Msg::Tool {
                call_id: "c1".into(),
                name: "read_file".into(),
                content: "1#AA| fn a() {}".into(),
            },
        ];
        for wire in [WireKind::OpenAi, WireKind::Anthropic, WireKind::Ollama] {
            let e = ep(wire, "http://h/v1");
            let before = build_request(&e, "sys", &[spec("read_file")], &msgs)["messages"]
                .as_array()
                .unwrap()
                .clone();
            msgs.push(Msg::User("more".into()));
            let after = build_request(&e, "sys", &[spec("read_file")], &msgs)["messages"]
                .as_array()
                .unwrap()
                .clone();
            msgs.pop();
            assert_eq!(after[..before.len()], before[..], "{wire:?}");
        }
    }

    #[test]
    fn anthropic_merges_adjacent_tool_results_and_keeps_roles_alternating() {
        let msgs = [
            Msg::User("go".into()),
            Msg::Assistant {
                text: String::new(),
                calls: vec![
                    ToolCallRecord {
                        id: "a".into(),
                        name: "x".into(),
                        args: json!({}),
                    },
                    ToolCallRecord {
                        id: "b".into(),
                        name: "y".into(),
                        args: json!({}),
                    },
                ],
            },
            Msg::Tool {
                call_id: "a".into(),
                name: "x".into(),
                content: "ra".into(),
            },
            Msg::Tool {
                call_id: "b".into(),
                name: "y".into(),
                content: "rb".into(),
            },
        ];
        let body = build_request(&ep(WireKind::Anthropic, "http://h"), "sys", &[], &msgs);
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[2]["content"].as_array().unwrap().len(), 2);
        assert_eq!(body["system"], "sys");
        assert_eq!(body["max_tokens"], 4096);
    }

    #[test]
    fn sse_decoder_handles_split_chunks_and_crlf() {
        let mut d = SseDecoder::default();
        assert!(d.feed(b"event: x\r\ndata: {\"a\"").is_empty());
        assert_eq!(
            d.feed(b":1}\r\n\r\ndata: [DONE]\n\n"),
            ["{\"a\":1}", "[DONE]"]
        );
        // A multi-byte character split across chunks survives.
        let bytes = "data: héllo\n\n".as_bytes();
        let mut d = SseDecoder::default();
        assert!(d.feed(&bytes[..8]).is_empty());
        assert_eq!(d.feed(&bytes[8..]), ["héllo"]);
    }

    #[test]
    fn openai_accumulator_joins_text_reasoning_and_fragmented_tool_calls() {
        let mut a = Accumulator::default();
        for v in [
            json!({"choices":[{"delta":{"reasoning_content":"hmm"}}]}),
            json!({"choices":[{"delta":{"content":"Hel"}}]}),
            json!({"choices":[{"delta":{"content":"lo","tool_calls":[{"index":0,"id":"c9","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a\"}"}}]}}]}),
            json!({"usage":{"prompt_tokens":10,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":6}},"choices":[]}),
        ] {
            a.feed_openai(&v).unwrap();
        }
        let r = a.finish();
        assert_eq!(r.text, "<think>\nhmm\n</think>\nHello");
        assert_eq!(
            r.calls,
            [RawCall {
                id: "c9".into(),
                name: "read_file".into(),
                arguments: "{\"path\":\"a\"}".into()
            }]
        );
        assert_eq!(
            r.usage,
            Usage {
                input_tokens: 10,
                output_tokens: 4,
                cached_tokens: 6
            }
        );
    }

    #[test]
    fn anthropic_accumulator_handles_blocks_and_errors() {
        let mut a = Accumulator::default();
        for v in [
            json!({"type":"message_start","message":{"usage":{"input_tokens":7,"cache_read_input_tokens":5}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}),
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t1","name":"finish_task"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"summary\":"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"done\"}"}}),
            json!({"type":"message_delta","usage":{"output_tokens":3}}),
        ] {
            a.feed_anthropic(&v).unwrap();
        }
        let r = a.finish();
        assert_eq!(r.text, "ok");
        assert_eq!(r.calls[0].arguments, "{\"summary\":\"done\"}");
        assert_eq!(
            r.usage,
            Usage {
                input_tokens: 7,
                output_tokens: 3,
                cached_tokens: 5
            }
        );
        assert!(
            Accumulator::default()
                .feed_anthropic(&json!({"type":"error","error":{"message":"overloaded"}}))
                .is_err()
        );
    }
}
