//! The agent loop: call the model, run its tool calls through the broker, feed results back.
//! Small local models often answer with a plan instead of a tool call, so the loop nudges
//! them (up to a limit) and repairs malformed tool JSON.

use anvil_adapters::EmittedEvent;
use anvil_protocol::EventKind;
use serde_json::{Value, json};

use crate::HarnessError;
use crate::compact::{compact, prefix_tokens};
use crate::prompt::StablePrefix;
use crate::repair::{extract_embedded_calls, repair_json, split_think};
use crate::tools::ToolEnv;
use crate::wire::{Msg, RawCall, ToolCallRecord, Usage, WireClient};

const NUDGE: &str = "You answered without calling a tool. If work remains, call the next tool now. \
If the task is complete, call finish_task with a summary.";
const MAX_EVENT_OUTPUT_CHARS: usize = 2000;

#[derive(Debug, Clone)]
pub struct AgentLimits {
    /// Model calls per turn.
    pub max_steps: usize,
    /// Nudges sent after tool-less answers, before the answer is accepted as final.
    pub max_nudges: usize,
    /// Context window of the model in tokens; the history is compacted to stay inside it.
    pub context_tokens: usize,
}

impl Default for AgentLimits {
    fn default() -> Self {
        Self {
            max_steps: 30,
            max_nudges: 2,
            context_tokens: crate::wire::DEFAULT_NUM_CTX as usize,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The model called `finish_task`.
    Finished,
    /// The model kept answering without tools after every nudge.
    Stalled,
    StepLimit,
}

#[derive(Debug)]
pub struct AgentRun {
    pub events: Vec<EmittedEvent>,
    pub usage: Usage,
    /// Prompt size of the last model call, i.e. how full the context window is.
    pub last_context: u64,
    pub ending: Ending,
    pub steps: usize,
    pub nudges: usize,
}

fn event(kind: EventKind, payload: Value) -> EmittedEvent {
    EmittedEvent { kind, payload }
}

fn clip(s: &str) -> String {
    if s.chars().count() <= MAX_EVENT_OUTPUT_CHARS {
        return s.to_string();
    }
    let head: String = s.chars().take(MAX_EVENT_OUTPUT_CHARS).collect();
    format!("{head}… [truncated]")
}

pub async fn run_agent(
    client: &WireClient,
    env: &ToolEnv,
    prefix: &StablePrefix,
    user_message: String,
    limits: &AgentLimits,
) -> Result<AgentRun, HarnessError> {
    let known: Vec<&str> = prefix.tools.iter().map(|t| t.name.as_str()).collect();
    let overhead = prefix_tokens(&prefix.system, &prefix.tools);
    let mut history = vec![Msg::User(user_message)];
    let mut events = Vec::new();
    let mut usage = Usage::default();
    let mut last_context = 0u64;
    let (mut nudges, mut steps) = (0, 0);
    let ending = loop {
        if steps >= limits.max_steps {
            break Ending::StepLimit;
        }
        steps += 1;
        if let Some(c) = compact(&mut history, overhead, limits.context_tokens) {
            events.push(event(
                EventKind::TextDelta,
                json!({
                    "text": format!(
                        "(context trimmed to fit the window: ~{} → ~{} tokens; {} old outputs elided, {} old steps dropped)",
                        c.tokens_before, c.tokens_after, c.elided_outputs, c.dropped_steps
                    ),
                    "compacted": true,
                }),
            ));
        }
        let reply = client
            .complete(&prefix.system, &prefix.tools, &history)
            .await?;
        if reply.usage.input_tokens > 0 {
            last_context = reply.usage.input_tokens + reply.usage.output_tokens;
        }
        usage.input_tokens += reply.usage.input_tokens;
        usage.output_tokens += reply.usage.output_tokens;
        usage.cached_tokens += reply.usage.cached_tokens;

        let (text, calls) = if reply.calls.is_empty() {
            extract_embedded_calls(&reply.text)
        } else {
            (reply.text.clone(), reply.calls.clone())
        };
        let (visible, thoughts) = split_think(&text);
        if !visible.is_empty() || !thoughts.is_empty() {
            events.push(event(
                EventKind::TextDelta,
                json!({ "text": visible, "thinking": thoughts.join("\n\n") }),
            ));
        }

        // Keep the model's own words, <think> blocks included, in the history.
        let records: Vec<ToolCallRecord> = calls.iter().map(record).collect();
        history.push(Msg::Assistant {
            text,
            calls: records.clone(),
        });

        if calls.is_empty() {
            if nudges >= limits.max_nudges {
                break Ending::Stalled;
            }
            nudges += 1;
            history.push(Msg::User(NUDGE.to_string()));
            continue;
        }

        let mut finished = false;
        for (call, rec) in calls.iter().zip(&records) {
            events.push(event(
                EventKind::ToolCall,
                json!({ "id": rec.id, "tool": rec.name, "args": rec.args }),
            ));
            let content = if !known.contains(&call.name.as_str()) {
                crate::tools::ToolResult {
                    ok: false,
                    content: format!(
                        "unknown tool '{}'. Available: {}",
                        call.name,
                        known.join(", ")
                    ),
                    finished: None,
                }
            } else {
                match repair_json(&call.arguments) {
                    Ok(args) => env.execute(&call.name, &args).await,
                    Err(e) => crate::tools::ToolResult {
                        ok: false,
                        content: format!(
                            "the arguments are not valid JSON ({e}). Send one JSON object."
                        ),
                        finished: None,
                    },
                }
            };
            events.push(event(
                EventKind::ToolResult,
                json!({ "id": rec.id, "tool": rec.name, "ok": content.ok, "output": clip(&content.content) }),
            ));
            if let Some(summary) = &content.finished {
                events.push(event(
                    EventKind::TextDelta,
                    json!({ "text": summary, "final": true }),
                ));
                finished = true;
            }
            history.push(Msg::Tool {
                call_id: rec.id.clone(),
                name: rec.name.clone(),
                content: content.content,
            });
        }
        if finished {
            break Ending::Finished;
        }
    };

    let note = match ending {
        Ending::Finished => None,
        Ending::Stalled => {
            Some("The model kept answering without using tools; its last answer is shown above.")
        }
        Ending::StepLimit => Some("Stopped: the step limit for one turn was reached."),
    };
    if let Some(note) = note {
        events.push(event(
            EventKind::TextDelta,
            json!({ "text": note, "stalled": ending == Ending::Stalled }),
        ));
    }
    Ok(AgentRun {
        events,
        usage,
        last_context,
        ending,
        steps,
        nudges,
    })
}

/// Arguments that cannot be repaired are stored as `{}`; the tool result tells the model why.
fn record(c: &RawCall) -> ToolCallRecord {
    ToolCallRecord {
        id: c.id.clone(),
        name: c.name.clone(),
        args: repair_json(&c.arguments).unwrap_or_else(|_| json!({})),
    }
}
