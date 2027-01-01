//! End-to-end tests of the local harness against a scripted model server (no real LLM, no
//! API spend): the server replays canned replies over SSE on both wires and records requests.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anvil_adapters::{EngineAdapter, TurnInput, TurnOutput};
use anvil_broker::{Broker, HookBus, TurnRateLimiter};
use anvil_local_harness::hashline::line_hash;
use anvil_local_harness::wire::WireKind;
use anvil_local_harness::{AgentLimits, LocalAdapter, LocalConfig};
use anvil_protocol::{ApprovalStatus, AutonomyTier, EventKind};
use anvil_store::Store;
use axum::body::Body;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::sync::broadcast;

#[derive(Clone, Default)]
struct Step {
    text: String,
    calls: Vec<(String, Value)>,
    /// Sent as the raw argument string instead of `calls` JSON, to simulate malformed output.
    raw_args: Option<String>,
}

impl Step {
    fn say(text: &str) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
    fn call(name: &str, args: Value) -> Self {
        Self {
            calls: vec![(name.into(), args)],
            ..Default::default()
        }
    }
    fn with_text(mut self, text: &str) -> Self {
        self.text = text.into();
        self
    }
    fn raw(name: &str, raw: &str) -> Self {
        Self {
            calls: vec![(name.into(), Value::Null)],
            raw_args: Some(raw.into()),
            ..Default::default()
        }
    }
}

#[derive(Default)]
struct Mock {
    script: Mutex<VecDeque<Step>>,
    requests: Mutex<Vec<Value>>,
}

fn halves(s: &str) -> (String, String) {
    let mid = s
        .char_indices()
        .nth(s.chars().count() / 2)
        .map_or(s.len(), |(i, _)| i);
    (s[..mid].to_string(), s[mid..].to_string())
}

fn sse(events: &[(&str, Value)]) -> String {
    events
        .iter()
        .map(|(name, v)| format!("event: {name}\ndata: {v}\n\n"))
        .collect()
}

fn render(step: &Step, n: usize, wire: WireKind) -> String {
    let args_of = |c: &(String, Value)| step.raw_args.clone().unwrap_or_else(|| c.1.to_string());
    let (t1, t2) = halves(&step.text);
    let mut ev: Vec<(&str, Value)> = Vec::new();
    match wire {
        WireKind::OpenAi => {
            for t in [&t1, &t2].into_iter().filter(|t| !t.is_empty()) {
                ev.push(("message", json!({"choices":[{"delta":{"content":t}}]})));
            }
            for (i, c) in step.calls.iter().enumerate() {
                let (a1, a2) = halves(&args_of(c));
                let id = format!("c{n}_{i}");
                ev.push(("message", json!({"choices":[{"delta":{"tool_calls":[{"index":i,"id":id,"function":{"name":c.0,"arguments":a1}}]}}]})));
                ev.push(("message", json!({"choices":[{"delta":{"tool_calls":[{"index":i,"function":{"arguments":a2}}]}}]})));
            }
            ev.push(("message", json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":4}}})));
            let mut out = sse(&ev);
            out.push_str("data: [DONE]\n\n");
            out
        }
        WireKind::Ollama => {
            for t in [&t1, &t2].into_iter().filter(|t| !t.is_empty()) {
                ev.push((
                    "line",
                    json!({"message":{"role":"assistant","content":t},"done":false}),
                ));
            }
            for c in &step.calls {
                let args = match &step.raw_args {
                    Some(raw) => json!(raw),
                    None => c.1.clone(),
                };
                ev.push(("line", json!({"message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":c.0,"arguments":args}}]},"done":false})));
            }
            ev.push(("line", json!({"message":{"role":"assistant","content":""},"done":true,"prompt_eval_count":10,"eval_count":5})));
            ev.iter().map(|(_, v)| format!("{v}\n")).collect()
        }
        WireKind::Anthropic => {
            ev.push(("message_start", json!({"type":"message_start","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":4}}})));
            let mut idx = 0;
            if !step.text.is_empty() {
                ev.push(("content_block_start", json!({"type":"content_block_start","index":idx,"content_block":{"type":"text","text":""}})));
                for t in [&t1, &t2].into_iter().filter(|t| !t.is_empty()) {
                    ev.push(("content_block_delta", json!({"type":"content_block_delta","index":idx,"delta":{"type":"text_delta","text":t}})));
                }
                idx += 1;
            }
            for (i, c) in step.calls.iter().enumerate() {
                let (a1, a2) = halves(&args_of(c));
                ev.push(("content_block_start", json!({"type":"content_block_start","index":idx,"content_block":{"type":"tool_use","id":format!("c{n}_{i}"),"name":c.0,"input":{}}})));
                for a in [&a1, &a2] {
                    ev.push(("content_block_delta", json!({"type":"content_block_delta","index":idx,"delta":{"type":"input_json_delta","partial_json":a}})));
                }
                idx += 1;
            }
            ev.push((
                "message_delta",
                json!({"type":"message_delta","usage":{"output_tokens":5}}),
            ));
            ev.push(("message_stop", json!({"type":"message_stop"})));
            sse(&ev)
        }
    }
}

async fn serve(m: Arc<Mock>, wire: WireKind, body: Value) -> Response {
    let n = {
        let mut reqs = m.requests.lock().unwrap();
        reqs.push(body);
        reqs.len()
    };
    let Some(step) = m.script.lock().unwrap().pop_front() else {
        return Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Body::from("script exhausted"))
            .unwrap();
    };
    let bytes = render(&step, n, wire).into_bytes();
    // Small chunks so SSE events straddle network reads.
    let chunks: Vec<Result<Vec<u8>, Infallible>> =
        bytes.chunks(13).map(|c| Ok(c.to_vec())).collect();
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap()
}

struct Rig {
    mock: Arc<Mock>,
    adapter: Arc<LocalAdapter>,
    cfg: LocalConfig,
    broker: Arc<Broker>,
    store: Store,
    session_id: String,
    work: tempfile::TempDir,
}

async fn rig(wire: WireKind, script: Vec<Step>) -> Rig {
    rig_with_window(wire, script, AgentLimits::default().context_tokens).await
}

async fn rig_with_window(wire: WireKind, script: Vec<Step>, context_tokens: usize) -> Rig {
    let mock = Arc::new(Mock {
        script: Mutex::new(script.into()),
        ..Default::default()
    });
    let app = Router::new()
        .route(
            "/v1/chat/completions",
            post(|State(m): State<Arc<Mock>>, Json(b): Json<Value>| serve(m, WireKind::OpenAi, b)),
        )
        .route(
            "/api/chat",
            post(|State(m): State<Arc<Mock>>, Json(b): Json<Value>| serve(m, WireKind::Ollama, b)),
        )
        .route(
            "/v1/messages",
            post(|State(m): State<Arc<Mock>>, Json(b): Json<Value>| {
                serve(m, WireKind::Anthropic, b)
            }),
        )
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let store = Store::open_in_memory().unwrap();
    let project = store.create_project("p", "/tmp/p", "main").unwrap();
    let work = tempfile::tempdir().unwrap();
    let session = store
        .create_session(
            &project.id,
            None,
            "local",
            "wt",
            &work.path().to_string_lossy(),
            AutonomyTier::Medium,
            None,
        )
        .unwrap();
    let (tx, _) = broadcast::channel(16);
    let broker = Arc::new(Broker::new(
        store.clone(),
        tx,
        HookBus::default(),
        TurnRateLimiter::per_minute(1000),
    ));
    let cfg = LocalConfig {
        base_url: if wire != WireKind::Anthropic && wire != WireKind::Ollama {
            format!("{base}/v1")
        } else {
            base
        },
        model: Some("test-model".into()),
        wire,
        limits: AgentLimits {
            max_steps: 10,
            max_nudges: 2,
            context_tokens,
        },
        idle_timeout: Duration::from_secs(5),
        ..Default::default()
    };
    std::fs::create_dir_all(work.path().join("src")).unwrap();
    std::fs::write(
        work.path().join("src/lib.rs"),
        "fn old_name() {}\nfn keep() {}\n",
    )
    .unwrap();
    Rig {
        mock,
        adapter: Arc::new(LocalAdapter::new(broker.clone(), cfg.clone())),
        cfg,
        broker,
        store,
        session_id: session.id,
        work,
    }
}

impl Rig {
    fn input(&self, tier: AutonomyTier) -> TurnInput {
        TurnInput {
            session_id: self.session_id.clone(),
            worktree_path: self.work.path().to_path_buf(),
            prompt: "rename old_name to new_name".into(),
            autonomy_tier: tier,
            mcp_url: None,
            mcp_servers: Vec::new(),
        }
    }
    async fn run(&self, tier: AutonomyTier) -> TurnOutput {
        self.adapter.run_turn(self.input(tier)).await.unwrap()
    }
    fn requests(&self) -> Vec<Value> {
        self.mock.requests.lock().unwrap().clone()
    }
    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.work.path().join(rel)).unwrap()
    }
}

fn tool_results(out: &TurnOutput) -> Vec<(String, bool, String)> {
    out.events
        .iter()
        .filter(|e| e.kind == EventKind::ToolResult)
        .map(|e| {
            (
                e.payload["tool"].as_str().unwrap().into(),
                e.payload["ok"].as_bool().unwrap(),
                e.payload["output"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn edit_step(old_line: &str, new: &str) -> Step {
    let a = format!("1#{}", line_hash(old_line));
    Step::call(
        "hashline_edit",
        json!({"path":"src/lib.rs","edits":[{"start_anchor":a,"end_anchor":a,"new_content":new}]}),
    )
}

fn five_step_script() -> Vec<Step> {
    vec![
        Step::call("search_files", json!({"pattern":"old_name"})),
        Step::call("read_file", json!({"path":"src/lib.rs"})),
        edit_step("fn old_name() {}", "fn new_name() {}"),
        Step::call("run_command", json!({"command":"echo checked"})),
        Step::call("finish_task", json!({"summary":"renamed"})),
    ]
}

#[tokio::test]
async fn read_edit_finish_modifies_the_worktree_and_keeps_the_prefix_byte_identical() {
    for wire in [WireKind::OpenAi, WireKind::Anthropic, WireKind::Ollama] {
        let r = rig(wire, five_step_script()).await;
        let out = r.run(AutonomyTier::Medium).await;

        assert_eq!(
            r.read("src/lib.rs"),
            "fn new_name() {}\nfn keep() {}\n",
            "{wire:?}"
        );
        let results = tool_results(&out);
        assert_eq!(
            results.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
            [
                "search_files",
                "read_file",
                "hashline_edit",
                "run_command",
                "finish_task"
            ]
        );
        assert!(results.iter().all(|r| r.1), "{results:?}");
        let source = Path::new("src").join("lib.rs");
        let expected = format!("{}:1: fn old_name() {{}}", source.display());
        assert!(results[0].2.contains(&expected), "{:?}", results[0]);
        assert!(results[1].2.contains(&format!(
            "1#{}| fn old_name() {{}}",
            line_hash("fn old_name() {}")
        )));
        assert!(results[3].2.contains("checked") && results[3].2.contains("exit code 0"));
        assert_eq!(
            (
                out.usage.input_tokens,
                out.usage.output_tokens,
                out.usage.cached_tokens
            ),
            (50, 25, if wire == WireKind::Ollama { 0 } else { 20 }),
            "{wire:?}"
        );
        let last = out.events.last().unwrap();
        assert_eq!(
            (
                last.kind,
                last.payload["final"].as_bool(),
                last.payload["text"].as_str()
            ),
            (EventKind::TextDelta, Some(true), Some("renamed"))
        );

        // Turns 1..5: same system prompt, same sorted tool JSON, history only appended to.
        let reqs = r.requests();
        assert_eq!(reqs.len(), 5);
        let system_of = |q: &Value| match wire {
            WireKind::OpenAi | WireKind::Ollama => q["messages"][0].clone(),
            WireKind::Anthropic => q["system"].clone(),
        };
        let system = system_of(&reqs[0]).to_string();
        assert!(
            system.contains("src/lib.rs") && system.contains("Repository map"),
            "{system}"
        );
        for (i, q) in reqs.iter().enumerate() {
            assert_eq!(
                system_of(q).to_string(),
                system,
                "system differs at request {i}"
            );
            assert_eq!(
                q["tools"].to_string(),
                reqs[0]["tools"].to_string(),
                "tools differ at request {i}"
            );
            if i > 0 {
                let (prev, cur) = (
                    reqs[i - 1]["messages"].as_array().unwrap(),
                    q["messages"].as_array().unwrap(),
                );
                assert!(cur.len() > prev.len());
                assert_eq!(
                    cur[..prev.len()],
                    prev[..],
                    "history rewritten at request {i}"
                );
            }
        }
        let names: Vec<_> = match wire {
            WireKind::OpenAi | WireKind::Ollama => reqs[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["function"]["name"].as_str().unwrap().to_string())
                .collect(),
            WireKind::Anthropic => reqs[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_string())
                .collect(),
        };
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        // Volatile state sits in the tail user message, not the prefix.
        let first_user = reqs[0]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "user")
            .unwrap();
        assert!(first_user.to_string().contains("git status --short"));
        assert!(!system.contains("git status --short"));
    }
}

#[tokio::test]
async fn stale_anchor_is_rejected_without_touching_the_file_and_returns_fresh_lines() {
    let actual = line_hash("fn old_name() {}");
    let wrong = if actual == "AA" { "BB" } else { "AA" };
    let bad = format!("1#{wrong}");
    let r = rig(WireKind::OpenAi, vec![
        Step::call("hashline_edit", json!({"path":"src/lib.rs","edits":[{"start_anchor":bad,"end_anchor":bad,"new_content":"fn x() {}"}]})),
        Step::call("finish_task", json!({"summary":"gave up"})),
    ])
    .await;
    let out = r.run(AutonomyTier::Medium).await;
    assert_eq!(r.read("src/lib.rs"), "fn old_name() {}\nfn keep() {}\n");
    let (tool, ok, text) = &tool_results(&out)[0];
    assert_eq!((tool.as_str(), *ok), ("hashline_edit", false));
    assert!(
        text.contains("stale anchor") && text.contains(&format!("1#{actual}| fn old_name() {{}}")),
        "{text}"
    );
    // The model sees the same message in its next request.
    let second = r.requests()[1].to_string();
    assert!(second.contains("stale anchor"));
}

#[tokio::test]
async fn prose_stall_triggers_a_nudge_and_the_retry_succeeds() {
    let r = rig(
        WireKind::OpenAi,
        vec![
            Step::say("I will now rename the function."),
            Step::call("write_file", json!({"path":"notes.txt","content":"done"})),
            Step::call("finish_task", json!({"summary":"ok"})),
        ],
    )
    .await;
    let out = r.run(AutonomyTier::Medium).await;
    assert_eq!(r.read("notes.txt"), "done");
    let second = &r.requests()[1]["messages"];
    let last = second.as_array().unwrap().last().unwrap();
    assert_eq!(last["role"], "user");
    assert!(
        last["content"]
            .as_str()
            .unwrap()
            .contains("without calling a tool")
    );
    assert!(
        out.events
            .iter()
            .all(|e| e.payload["stalled"].as_bool() != Some(true))
    );
}

#[tokio::test]
async fn stall_is_accepted_after_two_nudges() {
    let r = rig(
        WireKind::OpenAi,
        vec![
            Step::say("plan 1"),
            Step::say("plan 2"),
            Step::say("plan 3"),
        ],
    )
    .await;
    let out = r.run(AutonomyTier::Medium).await;
    assert_eq!(r.requests().len(), 3);
    let last = out.events.last().unwrap();
    assert_eq!(last.payload["stalled"], true);
    assert_eq!(r.read("src/lib.rs"), "fn old_name() {}\nfn keep() {}\n");
}

#[tokio::test]
async fn think_blocks_survive_tool_turns_and_are_reported_separately() {
    let r = rig(
        WireKind::OpenAi,
        vec![
            Step::call("read_file", json!({"path":"src/lib.rs"}))
                .with_text("<think>plan the edit</think>Reading the file."),
            Step::call("finish_task", json!({"summary":"x"})),
        ],
    )
    .await;
    let out = r.run(AutonomyTier::Medium).await;
    let assistant = r.requests()[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "assistant")
        .unwrap()
        .clone();
    assert!(
        assistant["content"]
            .as_str()
            .unwrap()
            .contains("<think>plan the edit</think>"),
        "{assistant}"
    );
    let first = &out.events[0];
    assert_eq!(
        (
            first.payload["text"].as_str(),
            first.payload["thinking"].as_str()
        ),
        (Some("Reading the file."), Some("plan the edit"))
    );
}

#[tokio::test]
async fn malformed_tool_json_and_text_style_tool_calls_are_repaired() {
    let r = rig(WireKind::OpenAi, vec![
        Step::raw("read_file", "```json\n{\"path\": \"src/lib.rs\",}\n```"),
        Step::say("<tool_call>{\"name\":\"write_file\",\"arguments\":{\"path\":\"b.txt\",\"content\":\"hi\"}}</tool_call>"),
        Step::call("finish_task", json!({"summary":"x"})),
    ])
    .await;
    let out = r.run(AutonomyTier::Medium).await;
    let results = tool_results(&out);
    assert_eq!((results[0].0.as_str(), results[0].1), ("read_file", true));
    assert_eq!(r.read("b.txt"), "hi");
    // The text-style call was moved out of the text into a structured call in the history.
    let third = r.requests()[2]["messages"].to_string();
    assert!(third.contains("\"tool_calls\"") && !third.contains("<tool_call>"));
}

#[tokio::test]
async fn bad_arguments_and_unknown_tools_become_tool_errors_not_crashes() {
    let r = rig(
        WireKind::OpenAi,
        vec![
            Step::raw("read_file", "{\"path\": "),
            Step::call("teleport", json!({})),
            Step::call("write_file", json!({"path":"../escape.txt","content":"x"})),
            Step::call("finish_task", json!({"summary":"x"})),
        ],
    )
    .await;
    let out = r.run(AutonomyTier::Medium).await;
    let results = tool_results(&out);
    assert!(!results[0].1 && results[0].2.contains("not valid JSON"));
    assert!(!results[1].1 && results[1].2.contains("unknown tool 'teleport'"));
    assert!(
        !results[2].1 && results[2].2.contains("outside worktree"),
        "{}",
        results[2].2
    );
    assert!(!r.work.path().parent().unwrap().join("escape.txt").exists());
}

#[tokio::test]
async fn read_only_tier_denies_edits_and_low_tier_waits_for_approval() {
    // read_only: the edit never reaches the disk.
    let r = rig(
        WireKind::OpenAi,
        vec![
            edit_step("fn old_name() {}", "fn new_name() {}"),
            Step::call("finish_task", json!({"summary":"x"})),
        ],
    )
    .await;
    let out = r.run(AutonomyTier::ReadOnly).await;
    let (_, ok, text) = &tool_results(&out)[0];
    assert!(
        !ok && text.starts_with("Denied: autonomy tier 'read_only'"),
        "{text}"
    );
    assert_eq!(r.read("src/lib.rs"), "fn old_name() {}\nfn keep() {}\n");

    // low: the write suspends until a human approves it.
    let r = rig(
        WireKind::OpenAi,
        vec![
            edit_step("fn old_name() {}", "fn new_name() {}"),
            Step::call("finish_task", json!({"summary":"x"})),
        ],
    )
    .await;
    let (adapter, input) = (r.adapter.clone(), r.input(AutonomyTier::Low));
    let turn = tokio::spawn(async move { adapter.run_turn(input).await.unwrap() });
    let id = loop {
        if let Some(a) = r
            .store
            .list_approvals(Some(ApprovalStatus::Pending))
            .unwrap()
            .first()
        {
            break a.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(r.read("src/lib.rs"), "fn old_name() {}\nfn keep() {}\n");
    r.broker.resolve(&id, true, None).unwrap();
    let out = turn.await.unwrap();
    assert!(tool_results(&out)[0].1);
    assert_eq!(r.read("src/lib.rs"), "fn new_name() {}\nfn keep() {}\n");
}

#[tokio::test]
async fn server_errors_fail_the_turn_with_a_readable_message() {
    let r = rig(WireKind::OpenAi, vec![]).await;
    let err = r
        .adapter
        .run_turn(r.input(AutonomyTier::Medium))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("500") && err.contains("script exhausted"),
        "{err}"
    );
    let _: &Path = r.work.path();
}

#[tokio::test]
async fn a_history_that_outgrows_the_window_is_compacted_and_the_prefix_stays_put() {
    let mut script: Vec<Step> = (0..4)
        .map(|_| Step::call("read_file", json!({"path":"big.txt"})))
        .collect();
    script.push(Step::call("finish_task", json!({"summary":"done"})));
    // ~4k tokens per read of big.txt in a 9k window: the history cannot hold four of them.
    let r = rig_with_window(WireKind::OpenAi, script, 9_000).await;
    let big: String = (0..400)
        .map(|i| format!("line {i:04} of the big file....\n"))
        .collect();
    std::fs::write(r.work.path().join("big.txt"), big).unwrap();
    let out = r.run(AutonomyTier::Medium).await;

    let notes: Vec<_> = out
        .events
        .iter()
        .filter(|e| e.payload["compacted"] == true)
        .collect();
    assert!(!notes.is_empty(), "no compaction event");
    assert!(
        notes[0].payload["text"]
            .as_str()
            .unwrap()
            .contains("context trimmed")
    );
    assert_eq!(out.events.last().unwrap().payload["text"], "done");

    let reqs = r.requests();
    assert_eq!(reqs.len(), 5);
    let has_marker = |q: &Value| {
        q["messages"]
            .to_string()
            .contains("Earlier steps were removed")
    };
    assert!(!has_marker(&reqs[1]));
    assert!(has_marker(reqs.last().unwrap()));
    // The system prompt and tool schemas are never touched, so that part of the cache survives.
    for q in &reqs {
        assert_eq!(q["messages"][0], reqs[0]["messages"][0]);
        assert_eq!(q["tools"], reqs[0]["tools"]);
    }
    // The task message stays first after the system prompt.
    assert!(
        reqs.last().unwrap()["messages"][1]["content"]
            .as_str()
            .unwrap()
            .starts_with("rename old_name")
    );
}

#[tokio::test]
async fn hashline_edit_restores_indentation_the_model_dropped_and_says_so() {
    let line = "    return 1";
    let a = format!("2#{}", line_hash(line));
    let r = rig(
        WireKind::OpenAi,
        vec![
            Step::call("hashline_edit", json!({"path":"py/f.py","edits":[{"start_anchor":a,"end_anchor":a,"new_content":"return 2"}]})),
            Step::call("finish_task", json!({"summary":"x"})),
        ],
    )
    .await;
    std::fs::create_dir_all(r.work.path().join("py")).unwrap();
    std::fs::write(r.work.path().join("py/f.py"), "def f():\n    return 1\n").unwrap();
    let out = r.run(AutonomyTier::Medium).await;
    assert_eq!(r.read("py/f.py"), "def f():\n    return 2\n");
    let (_, ok, text) = &tool_results(&out)[0];
    assert!(
        *ok && text.contains("Note: The new text for line 2 had no indentation")
            && text.contains("4 space(s)"),
        "{text}"
    );
}

#[tokio::test]
async fn prefix_bytes_are_identical_across_a_model_switch() {
    let script = vec![
        Step::call("finish_task", json!({"summary":"one"})),
        Step::call("finish_task", json!({"summary":"two"})),
        Step::call("finish_task", json!({"summary":"three"})),
    ];
    let r = rig(WireKind::Ollama, script).await;
    r.run(AutonomyTier::Medium).await;
    r.run(AutonomyTier::Medium).await;
    // Turn 3 runs on a different model, as after a device downgrade.
    let switched = LocalAdapter::new(
        r.broker.clone(),
        LocalConfig {
            model: Some("smaller-model".into()),
            ..r.cfg.clone()
        },
    );
    switched
        .run_turn(r.input(AutonomyTier::Medium))
        .await
        .unwrap();
    let reqs = r.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0]["model"], "test-model");
    assert_eq!(reqs[2]["model"], "smaller-model");
    assert_eq!(
        reqs[0]["messages"][0], reqs[2]["messages"][0],
        "system prompt"
    );
    assert_eq!(reqs[0]["tools"], reqs[2]["tools"], "tool schemas");
}
#[tokio::test]
async fn pack_skills_are_in_the_system_prompt_and_stay_byte_stable_across_turns() {
    let script = vec![
        Step::call("finish_task", json!({"summary":"one"})),
        Step::call("finish_task", json!({"summary":"two"})),
        Step::call("finish_task", json!({"summary":"three"})),
    ];
    let r = rig(WireKind::Ollama, script).await;
    let skill = |n: &str| anvil_protocol::SkillSummary {
        name: n.into(),
        description: format!("does {n}"),
    };
    let with = LocalAdapter::new(
        r.broker.clone(),
        LocalConfig {
            pack_skills: vec![skill("zeta"), skill("alpha")],
            ..r.cfg.clone()
        },
    );
    // One adapter with a snapshot, two turns; then an adapter without skills.
    with.run_turn(r.input(AutonomyTier::Medium)).await.unwrap();
    with.run_turn(r.input(AutonomyTier::Medium)).await.unwrap();
    r.run(AutonomyTier::Medium).await;
    let reqs = r.requests();
    let sys = |i: usize| reqs[i]["messages"][0].to_string();
    assert!(sys(0).contains("# Skills\\n- alpha: does alpha\\n- zeta: does zeta"));
    assert_eq!(sys(0), sys(1), "same snapshot, same bytes");
    assert!(!sys(2).contains("# Skills"));
    assert_eq!(
        reqs[0]["tools"], reqs[2]["tools"],
        "tool schemas never change"
    );
}
