use std::sync::Arc;

use anvil_protocol::LogLine;
use tracing::Level;
use tracing_subscriber::layer::SubscriberExt;

use super::*;

fn with_hub(f: impl FnOnce()) -> Arc<LogHub> {
    let hub = Arc::new(LogHub::default());
    let sub = tracing_subscriber::registry().with(hub.layer());
    tracing::subscriber::with_default(sub, f);
    hub
}

#[test]
fn ring_wraps_at_2000_lines() {
    let hub = LogHub::default();
    for i in 0..(RING_LINES + 5) {
        hub.push(LogLine {
            ts: i as i64,
            level: "info".into(),
            target: "t".into(),
            message: i.to_string(),
        });
    }
    let tail = hub.tail(Level::INFO);
    assert_eq!(tail.len(), RING_LINES);
    assert_eq!(tail[0].message, "5");
}

#[test]
fn sensitive_fields_and_long_hex_are_redacted() {
    let hash = "0123456789abcdef0123456789abcdef01234567";
    let hub = with_hub(|| {
        tracing::info!(
            token = "hunter2",
            api_key = "k",
            user = "ana",
            "hello {hash}"
        );
    });
    let line = &hub.tail(Level::INFO)[0];
    assert!(
        line.message.contains("token=[redacted]"),
        "{}",
        line.message
    );
    assert!(line.message.contains("api_key=[redacted]"));
    assert!(line.message.contains("user=\"ana\""));
    assert!(!line.message.contains("hunter2"));
    assert!(!line.message.contains(hash));
    assert_eq!(
        redact_hex("abc 0123456789abcdef0123456789abcdef x"),
        "abc [redacted] x"
    );
    assert_eq!(redact_hex("deadbeef"), "deadbeef");
}

#[test]
fn level_filter_keeps_the_requested_level_and_above() {
    let hub = with_hub(|| {
        tracing::info!("i");
        tracing::warn!("w");
        tracing::error!("e");
    });
    let msgs = |l| {
        hub.tail(l)
            .into_iter()
            .map(|x| x.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(msgs(Level::INFO), ["i", "w", "e"]);
    assert_eq!(msgs(Level::WARN), ["w", "e"]);
    assert_eq!(msgs(Level::ERROR), ["e"]);
}

#[tokio::test]
async fn sse_sends_the_tail_then_live_lines_and_resources_have_the_shape() {
    use anvil_protocol::TokenScope;
    let data = tempfile::tempdir().unwrap();
    let extra = tempfile::tempdir().unwrap();
    let state = crate::test_support::state_with(data.path(), extra.path());
    let (base, admin, anon) = crate::test_support::serve(&state).await;
    let line = |m: &str| LogLine {
        ts: 1,
        level: "warn".into(),
        target: "t".into(),
        message: m.into(),
    };
    state.logs.push(line("from-the-tail"));
    let viewer = crate::test_support::make_token(&state, TokenScope::Viewer);
    let mut resp = anon
        .get(format!("{base}/v1/logs/stream?level=warn&token={viewer}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut text = String::new();
    let mut pushed = false;
    while !text.contains("live-line") {
        if text.contains("from-the-tail") && !pushed {
            state.logs.push(line("live-line"));
            pushed = true;
        }
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(5), resp.chunk())
            .await
            .expect("in time")
            .unwrap()
            .expect("open");
        text.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(text.find("from-the-tail") < text.find("live-line"));
    let bad = admin
        .get(format!("{base}/v1/logs/stream?level=debug"))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);

    let res: serde_json::Value = admin
        .get(format!("{base}/v1/resources"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for k in [
        "version",
        "uptime_s",
        "running_sessions",
        "pending_approvals",
        "device_tier",
    ] {
        assert!(res.get(k).is_some(), "missing {k}: {res}");
    }
    // optional fields are numbers when present
    for k in ["cpu_percent", "mem_total_mb", "mem_available_mb"] {
        assert!(res.get(k).is_none_or(|v| v.is_number()), "{k}: {res}");
    }
    let parsed: anvil_protocol::ResourcesResponse = serde_json::from_value(res).unwrap();
    assert_eq!(parsed.running_sessions, 0);
}

#[tokio::test]
async fn a_lagging_receiver_ends_its_stream_without_affecting_the_hub() {
    let hub = LogHub::default();
    let rx = hub.tx.subscribe();
    for i in 0..(FEED_CAPACITY + 10) {
        hub.push(LogLine {
            ts: i as i64,
            level: "info".into(),
            target: "t".into(),
            message: i.to_string(),
        });
    }
    let items: Vec<_> = BroadcastStream::new(rx)
        .take_while(|i| futures_util::future::ready(i.is_ok()))
        .collect()
        .await;
    assert!(
        items.is_empty(),
        "the first read reports the lag and ends the stream"
    );
    hub.push(LogLine {
        ts: 0,
        level: "info".into(),
        target: "t".into(),
        message: "after".into(),
    });
    assert_eq!(hub.tail(Level::INFO).last().unwrap().message, "after");
}
