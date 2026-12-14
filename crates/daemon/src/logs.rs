//! A bounded in-memory log tail plus a live feed, fed by a `tracing` layer.
//!
//! Lines are redacted when formatted, so neither the ring nor the SSE feed ever holds a
//! secret that was logged under a sensitive field name or as a long hex string.
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anvil_protocol::LogLine;
use axum::extract::{Query, State};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use futures_util::stream::{self, Stream, StreamExt};
use serde::Deserialize;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

use crate::{ApiError, AppState};

pub const RING_LINES: usize = 2_000;
const FEED_CAPACITY: usize = 256;
const SENSITIVE: [&str; 5] = ["token", "authorization", "secret", "key", "password"];
const REDACTED: &str = "[redacted]";

pub struct LogHub {
    ring: Mutex<VecDeque<LogLine>>,
    tx: broadcast::Sender<LogLine>,
}

impl Default for LogHub {
    fn default() -> Self {
        Self {
            ring: Mutex::new(VecDeque::with_capacity(RING_LINES)),
            tx: broadcast::channel(FEED_CAPACITY).0,
        }
    }
}

impl LogHub {
    pub fn push(&self, line: LogLine) {
        let mut ring = self.ring.lock().expect("log ring");
        if ring.len() == RING_LINES {
            ring.pop_front();
        }
        ring.push_back(line.clone());
        drop(ring);
        let _ = self.tx.send(line);
    }

    /// The ring's lines at `level` or above, oldest first.
    pub fn tail(&self, min: Level) -> Vec<LogLine> {
        let ring = self.ring.lock().expect("log ring");
        ring.iter()
            .filter(|l| rank(&l.level) >= rank_of(min))
            .cloned()
            .collect()
    }

    pub fn layer(self: &Arc<Self>) -> LogLayer {
        LogLayer { hub: self.clone() }
    }
}

fn rank_of(level: Level) -> u8 {
    match level {
        Level::ERROR => 3,
        Level::WARN => 2,
        Level::INFO => 1,
        _ => 0,
    }
}

fn rank(level: &str) -> u8 {
    match level {
        "error" => 3,
        "warn" => 2,
        "info" => 1,
        _ => 0,
    }
}

/// Replaces every run of 32 or more hex characters.
pub(crate) fn redact_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for c in text.chars() {
        if c.is_ascii_hexdigit() {
            run.push(c);
            continue;
        }
        flush(&mut out, &mut run);
        out.push(c);
    }
    flush(&mut out, &mut run);
    out
}

fn flush(out: &mut String, run: &mut String) {
    out.push_str(if run.len() >= 32 { REDACTED } else { run });
    run.clear();
}

#[derive(Default)]
struct Fields {
    message: String,
    extra: Vec<String>,
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let name = field.name();
        if name == "message" {
            self.message = format!("{value:?}");
        } else if SENSITIVE
            .iter()
            .any(|s| name.to_ascii_lowercase().contains(s))
        {
            self.extra.push(format!("{name}={REDACTED}"));
        } else {
            self.extra.push(format!("{name}={value:?}"));
        }
    }
}

pub struct LogLayer {
    hub: Arc<LogHub>,
}

impl<S: Subscriber> Layer<S> for LogLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let mut message = fields.message;
        for e in fields.extra {
            if !message.is_empty() {
                message.push(' ');
            }
            message.push_str(&e);
        }
        let level = match *event.metadata().level() {
            Level::ERROR => "error",
            Level::WARN => "warn",
            Level::INFO => "info",
            Level::DEBUG => "debug",
            Level::TRACE => "trace",
        };
        self.hub.push(LogLine {
            ts: chrono::Utc::now().timestamp(),
            level: level.into(),
            target: event.metadata().target().into(),
            message: redact_hex(&message),
        });
    }
}

#[derive(Deserialize)]
pub(crate) struct LogQuery {
    level: Option<String>,
}

fn to_sse(line: &LogLine) -> SseEvent {
    SseEvent::default().data(serde_json::to_string(line).unwrap_or_default())
}

/// `GET /v1/logs/stream?level=info|warn|error`: the ring tail, then live lines. A client
/// that lags the feed is dropped.
pub(crate) async fn stream_logs(
    State(state): State<AppState>,
    Query(q): Query<LogQuery>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let min = match q.level.as_deref().unwrap_or("info") {
        "info" => Level::INFO,
        "warn" => Level::WARN,
        "error" => Level::ERROR,
        other => return Err(ApiError::BadRequest(format!("unknown level '{other}'"))),
    };
    // Subscribe before reading the tail so no line falls between the two.
    let rx = state.logs.tx.subscribe();
    let tail = state.logs.tail(min);
    let head = stream::iter(tail.into_iter().map(|l| Ok(to_sse(&l))));
    let live = BroadcastStream::new(rx)
        .take_while(|item| futures_util::future::ready(item.is_ok()))
        .filter_map(move |item| async move {
            let line = item.ok()?;
            (rank(&line.level) >= rank_of(min)).then(|| Ok(to_sse(&line)))
        });
    Ok(Sse::new(head.chain(live)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("heartbeat"),
    ))
}

#[cfg(test)]
mod tests;
