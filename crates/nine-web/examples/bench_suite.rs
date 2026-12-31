//! Reproducible Benchmark Suite (B01–B10) for Project NINE-Agent v0.2.0.
//!
//! Usage:
//!   cargo run --release -p nine-web --example bench_suite -- --mode mock
//!   cargo run --release -p nine-web --example bench_suite -- --mode live --api-base http://127.0.0.1:9191/v1 --nine-core-base http://127.0.0.1:9191
//!
//! Strictly distinguishes Mock Backend measurements from Live NINE-Core measurements.
//! All runs execute inside isolated temporary workspaces and never touch user data.

use anyhow::Result;
use chrono::Utc;
use futures_util::StreamExt;
use nine_agent_core::{estimate_tool_schema_tokens, AgentConfig, AgentRuntime};
use nine_context::{
    estimate_message_tokens, estimate_text_tokens, ContextBudgetConfig, ContextManager,
};
use nine_core_client::{
    ClientConfig, InferenceBackend, MockInferenceBackend, MockTurnStep, NineCoreBackend,
};
use nine_protocol::{
    AgentEvent, ApprovalMode, ChatMessage, ExecutionMode, TurnRequest, TurnRunRecord, TurnState,
};
use nine_tools::ToolRegistry;
use nine_web::build_router;
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message as TungMsg};

#[derive(Debug, Serialize)]
struct BenchRow {
    id: String,
    scenario: String,
    backend: String,
    variant: String,
    tool_count: usize,
    tool_schema_tokens: usize,
    prompt_tokens: usize,
    completion_tokens: usize,
    ttft_ms: f64,
    total_latency_ms: f64,
    decode_tps: f64,
    compression_ratio: Option<f64>,
    success: bool,
    notes: String,
}

fn make_temp_ws(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "nine_bench_{tag}_{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src").join("alpha.rs"),
        "pub fn compute_port() -> u16 {\n    8080\n}\n\npub fn greeting() -> &'static str {\n    \"hello nine-agent\"\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src").join("beta.rs"),
        "pub const MAX_RETRIES: usize = 4;\npub fn target_marker() -> &'static str { \"NINE_BENCH_TOKEN_42\" }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("README.md"),
        "# Bench Temp Project\nThis isolated repository is used by NINE-Agent B01-B10 benchmarks.\n",
    )
    .unwrap();
    dir
}

fn sum_msg_tokens(msgs: &[ChatMessage]) -> usize {
    msgs.iter().map(estimate_message_tokens).sum()
}

fn schema_stats_for(reg: &ToolRegistry, mode: ExecutionMode, prompt: &str) -> (usize, usize) {
    let cats = ToolRegistry::select_categories(mode, prompt, &BTreeSet::new());
    let defs = reg.definitions_for_categories(&cats);
    (defs.len(), estimate_tool_schema_tokens(&defs))
}

async fn run_mock_suite() -> Result<Vec<BenchRow>> {
    let mut rows = Vec::new();
    let reg = ToolRegistry::with_default_tools();

    // ---------------- B01: Simple Japanese chat (AllTools vs Auto vs Chat) ----------------
    let b01_prompt = "こんにちは。一言だけ挨拶してください。";
    for (variant, mode) in [
        ("v0.1_all_tools", ExecutionMode::AllTools),
        ("v0.2_auto", ExecutionMode::Auto),
        ("v0.2_chat", ExecutionMode::Chat),
    ] {
        let dir = make_temp_ws("b01");
        let mock = MockInferenceBackend::new(vec![MockTurnStep::text("こんにちは！")]);
        let handle = mock.clone();
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = mode;
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock))?;
        let sid = rt.new_session().await;
        let (tc, stoks) = schema_stats_for(&reg, mode, b01_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b01_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let calls = handle.recorded_calls();
        let sent_tools = calls.first().map(|c| c.tool_names.len()).unwrap_or(0);
        let prompt_toks = out.estimated_context_tokens + stoks;
        rows.push(BenchRow {
            id: "B01".into(),
            scenario: "Simple Japanese chat".into(),
            backend: "mock".into(),
            variant: variant.into(),
            tool_count: sent_tools,
            tool_schema_tokens: stoks,
            prompt_tokens: prompt_toks,
            completion_tokens: estimate_text_tokens(&out.final_text),
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: out.state == TurnState::Completed && sent_tools == tc,
            notes: format!("sent_tools={sent_tools} (schema ~{stoks} tok)"),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B02: Single file read (AllTools vs Auto) ----------------
    let b02_prompt = "src/alpha.rs を read_file で読んで関数名を教えて";
    for (variant, mode) in [
        ("v0.1_all_tools", ExecutionMode::AllTools),
        ("v0.2_auto", ExecutionMode::Auto),
    ] {
        let dir = make_temp_ws("b02");
        let mock = MockInferenceBackend::new(vec![
            MockTurnStep::tool_call("c_read", "read_file", r#"{"path":"src/alpha.rs"}"#),
            MockTurnStep::text("compute_port と greeting が定義されています。"),
        ]);
        let handle = mock.clone();
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = mode;
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock))?;
        let sid = rt.new_session().await;
        let (_, stoks) = schema_stats_for(&reg, mode, b02_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b02_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let calls = handle.recorded_calls();
        let sent_tools = calls.first().map(|c| c.tool_names.len()).unwrap_or(0);
        let msgs = rt.messages_for(&sid).await;
        let saw_file = msgs
            .iter()
            .any(|m| m.content.as_deref().unwrap_or("").contains("compute_port"));
        rows.push(BenchRow {
            id: "B02".into(),
            scenario: "Single file read".into(),
            backend: "mock".into(),
            variant: variant.into(),
            tool_count: sent_tools,
            tool_schema_tokens: stoks,
            prompt_tokens: out.estimated_context_tokens + stoks,
            completion_tokens: estimate_text_tokens(&out.final_text),
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: out.state == TurnState::Completed && saw_file,
            notes: format!("steps={}, read_verified={saw_file}", out.steps),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B03: Multi-file search ----------------
    let b03_prompt = "ワークスペース内のファイルを検索して NINE_BENCH_TOKEN_42 を見つけて";
    {
        let dir = make_temp_ws("b03");
        let mock = MockInferenceBackend::new(vec![
            MockTurnStep::tool_call("c_find", "find_files", r#"{"pattern":"*.rs"}"#),
            MockTurnStep::tool_call(
                "c_grep",
                "grep_search",
                r#"{"pattern":"NINE_BENCH_TOKEN_42"}"#,
            ),
            MockTurnStep::text("src/beta.rs に NINE_BENCH_TOKEN_42 を発見しました。"),
        ]);
        let handle = mock.clone();
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = ExecutionMode::Auto;
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock))?;
        let sid = rt.new_session().await;
        let (_, stoks) = schema_stats_for(&reg, ExecutionMode::Auto, b03_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b03_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let sent_tools = handle
            .recorded_calls()
            .first()
            .map(|c| c.tool_names.len())
            .unwrap_or(0);
        let found = rt.messages_for(&sid).await.iter().any(|m| {
            m.content
                .as_deref()
                .unwrap_or("")
                .contains("NINE_BENCH_TOKEN_42")
        });
        rows.push(BenchRow {
            id: "B03".into(),
            scenario: "Multi-file search".into(),
            backend: "mock".into(),
            variant: "v0.2_auto".into(),
            tool_count: sent_tools,
            tool_schema_tokens: stoks,
            prompt_tokens: out.estimated_context_tokens + stoks,
            completion_tokens: estimate_text_tokens(&out.final_text),
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: out.state == TurnState::Completed && found,
            notes: format!("steps={}, glob+grep_found={found}", out.steps),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B04: Small code edit + checkpoint ----------------
    let b04_prompt = "src/alpha.rs のポート番号を 8080 から 9090 に修正して";
    {
        let dir = make_temp_ws("b04");
        let mock = MockInferenceBackend::new(vec![
            MockTurnStep::tool_call("c_r", "read_file", r#"{"path":"src/alpha.rs"}"#),
            MockTurnStep::tool_call(
                "c_e",
                "edit_file",
                r#"{"path":"src/alpha.rs","target":"    8080","replacement":"    9090"}"#,
            ),
            MockTurnStep::text("ポートを 9090 に更新しました。"),
        ]);
        let handle = mock.clone();
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.approval_mode = ApprovalMode::AutoEdit;
        cfg.execution_mode = ExecutionMode::Coding;
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock))?;
        let sid = rt.new_session().await;
        let (_, stoks) = schema_stats_for(&reg, ExecutionMode::Coding, b04_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b04_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let edited = std::fs::read_to_string(dir.join("src").join("alpha.rs"))
            .unwrap_or_default()
            .contains("9090");
        let cp_count = rt.checkpoints().len();
        let sent_tools = handle
            .recorded_calls()
            .first()
            .map(|c| c.tool_names.len())
            .unwrap_or(0);
        rows.push(BenchRow {
            id: "B04".into(),
            scenario: "Small code edit + checkpoint".into(),
            backend: "mock".into(),
            variant: "v0.2_coding".into(),
            tool_count: sent_tools,
            tool_schema_tokens: stoks,
            prompt_tokens: out.estimated_context_tokens + stoks,
            completion_tokens: estimate_text_tokens(&out.final_text),
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: out.state == TurnState::Completed && edited && cp_count >= 1,
            notes: format!("file_updated={edited}, checkpoints={cp_count}"),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B05: Multi-tool task + mid-turn category unlock ----------------
    let b05_prompt =
        "プロジェクト構成を確認し、記憶に設計メモを保存してから必要に応じて追加カテゴリも確認して";
    {
        let dir = make_temp_ws("b05");
        let mock = MockInferenceBackend::new(vec![
            MockTurnStep::tool_call("c1", "list_dir", r#"{"path":"."}"#),
            MockTurnStep::tool_call(
                "c2",
                "memory_store",
                r#"{"title":"Bench Rule","content":"port=9090","category":"decision","pinned":true}"#,
            ),
            MockTurnStep::tool_call("c3", "tool_enable_category", r#"{"category":"nine_core"}"#),
            MockTurnStep::text("構成確認・記憶保存・カテゴリ拡張を完了しました。"),
        ]);
        let handle = mock.clone();
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = ExecutionMode::Auto;
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock))?;
        let sid = rt.new_session().await;
        let (_, stoks) = schema_stats_for(&reg, ExecutionMode::Auto, b05_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b05_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let calls = handle.recorded_calls();
        let unlocked = calls
            .last()
            .map(|c| c.tool_names.iter().any(|n| n == "nine_core_status"))
            .unwrap_or(false);
        let mem_cnt = rt.tool_ctx.store.memory_count()?;
        rows.push(BenchRow {
            id: "B05".into(),
            scenario: "Multi-tool + dynamic unlock".into(),
            backend: "mock".into(),
            variant: "v0.2_auto".into(),
            tool_count: calls.first().map(|c| c.tool_names.len()).unwrap_or(0),
            tool_schema_tokens: stoks,
            prompt_tokens: out.estimated_context_tokens + stoks,
            completion_tokens: estimate_text_tokens(&out.final_text),
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: out.state == TurnState::Completed && unlocked && mem_cnt >= 1,
            notes: format!(
                "steps={}, unlocked_nine_core={unlocked}, memories={mem_cnt}",
                out.steps
            ),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B06: 100-turn history compression & spec revision retention ----------------
    {
        let dir = make_temp_ws("b06");
        let store = nine_memory::AgentStore::open(dir.join("agent.db"))?;
        let mgr = ContextManager::new(ContextBudgetConfig::default());
        let mut msgs = Vec::new();
        msgs.push(ChatMessage::user(
            "目標: NINE-Agent v0.2.0 テスト仕様。ポート=8080、幅=48mm、タイムアウト=30s で実装開始。",
        ));
        msgs.push(ChatMessage::assistant(
            Some("承知しました。ポート=8080、幅=48mm で初期設計します。".into()),
            None,
            None,
        ));
        for i in 1..100 {
            if i == 35 {
                msgs.push(ChatMessage::user(
                    "仕様変更: ポートを 8080 から 9195 に変更してください。幅=52mm に拡大します。8080 は却下。",
                ));
                msgs.push(ChatMessage::assistant(
                    Some("ポート=9195、幅=52mm に仕様更新し、旧ポート 8080 を却下済みとして記録します。".into()),
                    None,
                    None,
                ));
            } else if i == 70 {
                msgs.push(ChatMessage::user(
                    "確認: ファイル crates/nine-context/src/lib.rs を更新し、cargo test は合格しました。",
                ));
                msgs.push(ChatMessage::assistant(
                    Some(
                        "crates/nine-context/src/lib.rs の更新とテスト合格を確認しました。".into(),
                    ),
                    None,
                    None,
                ));
            } else {
                msgs.push(ChatMessage::user(format!(
                    "ターン {i}: 進捗確認と詳細ログの精査を行います。モジュール {i} のエラー処理と状態遷移を検証中。"
                )));
                msgs.push(ChatMessage::assistant(
                    Some(format!(
                        "ターン {i} 完了: モジュール {i} のテストケースと境界条件を確認しました。"
                    )),
                    None,
                    None,
                ));
            }
        }
        let tokens_before = sum_msg_tokens(&msgs);
        let t0 = Instant::now();
        let res = mgr
            .compact_messages::<fn(String) -> std::future::Ready<Result<String, String>>, _>(
                "b06_sess", &mut msgs, None, &store, None, None,
            )
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let summary_md = res.summary.to_prompt_block();
        let has_new_spec = summary_md.contains("9195") && summary_md.contains("52mm");
        let has_archived = res.archived_count >= 180;
        let ratio = if res.tokens_before > 0 {
            res.tokens_after as f64 / res.tokens_before as f64
        } else {
            1.0
        };
        rows.push(BenchRow {
            id: "B06".into(),
            scenario: "100-turn history compression".into(),
            backend: "mock".into(),
            variant: "v0.2_structured_summary".into(),
            tool_count: 0,
            tool_schema_tokens: 0,
            prompt_tokens: tokens_before,
            completion_tokens: res.tokens_after,
            ttft_ms: 0.0,
            total_latency_ms: wall_ms,
            decode_tps: 0.0,
            compression_ratio: Some(ratio),
            success: has_new_spec && has_archived && res.tokens_after < res.tokens_before,
            notes: format!(
                "{} -> {} tok ({:.1}% size, archived={} msgs, spec_9195_52mm={has_new_spec})",
                res.tokens_before,
                res.tokens_after,
                ratio * 100.0,
                res.archived_count
            ),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B07: Large tool output archiving & retrieval ----------------
    {
        let dir = make_temp_ws("b07");
        let store = nine_memory::AgentStore::open(dir.join("agent.db"))?;
        let mgr = ContextManager::new(ContextBudgetConfig::default());
        let big_output = (0..600)
            .map(|i| format!("line_{i:04}: build_artifact_hash=abcdef0123456789 status=ok"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut msgs = vec![
            ChatMessage::user("大容量ログを解析して"),
            ChatMessage::assistant(None, None, None),
            ChatMessage::tool("tc_big", "run_command", big_output.clone()),
        ];
        let before = sum_msg_tokens(&msgs);
        let t0 = Instant::now();
        let archived = mgr.tidy_large_tool_outputs("b07_sess", &mut msgs, &store)?;
        let after = sum_msg_tokens(&msgs);
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let stub = msgs[2].content.as_deref().unwrap_or("");
        let aid = stub
            .split("archive_id=")
            .nth(1)
            .and_then(|s| s.split([',', ']', ' ']).next())
            .unwrap_or("")
            .trim_matches('"')
            .trim();
        let restored = store
            .get_archived_message(aid)?
            .and_then(|a| a.message.content)
            .map(|c| c == big_output)
            .unwrap_or(false);
        let ratio = after as f64 / before.max(1) as f64;
        rows.push(BenchRow {
            id: "B07".into(),
            scenario: "Large tool output (35KB)".into(),
            backend: "mock".into(),
            variant: "v0.2_archive_tidy".into(),
            tool_count: 1,
            tool_schema_tokens: 0,
            prompt_tokens: before,
            completion_tokens: after,
            ttft_ms: 0.0,
            total_latency_ms: wall_ms,
            decode_tps: 0.0,
            compression_ratio: Some(ratio),
            success: archived == 1 && restored && after < before / 4,
            notes: format!(
                "{before} -> {after} tok ({:.1}% size, exact_restore={restored})",
                ratio * 100.0
            ),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B08: Concurrent multi-session execution (4 sessions x 5 turns) ----------------
    {
        let dir = make_temp_ws("b08");
        let mock = MockInferenceBackend::echo_mode();
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.approval_mode = ApprovalMode::FullAuto;
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock))?;
        let mut sids = Vec::new();
        for _ in 0..4 {
            sids.push(rt.new_session().await);
        }
        let t0 = Instant::now();
        let mut handles = Vec::new();
        for (idx, sid) in sids.iter().cloned().enumerate() {
            let r = rt.clone();
            handles.push(tokio::spawn(async move {
                for step in 0..5 {
                    r.run_turn_request(TurnRequest::new(&sid, format!("SESS{idx}_TURN{step}")))
                        .await
                        .unwrap();
                }
            }));
        }
        for h in handles {
            h.await?;
        }
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let mut isolated = true;
        for (idx, sid) in sids.iter().enumerate() {
            let msgs = rt.messages_for(sid).await;
            if msgs.len() != 10 {
                isolated = false;
            }
            for m in &msgs {
                let txt = m.content.as_deref().unwrap_or("");
                for other in 0..4 {
                    if other != idx && txt.contains(&format!("SESS{other}_")) {
                        isolated = false;
                    }
                }
            }
        }
        rows.push(BenchRow {
            id: "B08".into(),
            scenario: "4 concurrent sessions x 5 turns".into(),
            backend: "mock".into(),
            variant: "v0.2_isolated".into(),
            tool_count: 0,
            tool_schema_tokens: 0,
            prompt_tokens: 0,
            completion_tokens: 20,
            ttft_ms: 0.0,
            total_latency_ms: wall_ms,
            decode_tps: 0.0,
            compression_ratio: None,
            success: isolated,
            notes: format!("20 turns completed, cross_contamination=0, isolated={isolated}"),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B09: Slow WebSocket client under 1,400-event lag burst ----------------
    {
        let dir = make_temp_ws("b09");
        let cfg = AgentConfig::for_workspace(dir.clone());
        let rt = AgentRuntime::with_backend(cfg, Arc::new(MockInferenceBackend::echo_mode()))?;
        let sid = rt.new_session().await;
        let app = build_router(rt.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let t0 = Instant::now();
        let (mut ws, _) = connect_async(format!("ws://{addr}/ws")).await?;
        for i in 0..1_400 {
            rt.events.emit(AgentEvent::ContentDelta {
                session_id: sid.clone(),
                turn_id: "b09_burst".into(),
                delta: format!("d{i} "),
            });
        }
        let sentinel = rt.events.emit(AgentEvent::Info {
            session_id: sid.clone(),
            message: "B09_SENTINEL_OK".into(),
        });

        let mut survived = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(250), ws.next()).await {
                Ok(Some(Ok(TungMsg::Text(txt)))) => {
                    if txt.contains("B09_SENTINEL_OK") || txt.contains("resync_required") {
                        survived = true;
                        break;
                    }
                }
                Ok(Some(Ok(TungMsg::Ping(_)))) => continue,
                _ => break,
            }
        }
        let (mut ws2, _) = connect_async(format!(
            "ws://{addr}/ws?last_seq={}&session_id={sid}",
            sentinel.seq.saturating_sub(1)
        ))
        .await?;
        let replayed = tokio::time::timeout(Duration::from_secs(2), ws2.next())
            .await
            .ok()
            .flatten()
            .and_then(|r| r.ok())
            .and_then(|m| m.into_text().ok())
            .map(|t| t.contains("B09_SENTINEL_OK"))
            .unwrap_or(false);
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let _ = ws.close(None).await;
        let _ = ws2.close(None).await;
        srv.abort();
        rows.push(BenchRow {
            id: "B09".into(),
            scenario: "Slow WS client (1400-event burst)".into(),
            backend: "mock".into(),
            variant: "v0.2_ws_resync".into(),
            tool_count: 0,
            tool_schema_tokens: 0,
            prompt_tokens: 0,
            completion_tokens: 1401,
            ttft_ms: 0.0,
            total_latency_ms: wall_ms,
            decode_tps: 0.0,
            compression_ratio: None,
            success: survived && replayed,
            notes: format!("lag_survived={survived}, reconnect_replay={replayed}"),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- B10: Cancellation mid-stream + Crash recovery ----------------
    {
        let dir = make_temp_ws("b10");
        let mock = MockInferenceBackend::new(vec![MockTurnStep {
            chunks: vec![
                "c1".into(),
                "c2".into(),
                "c3".into(),
                "c4".into(),
                "c5".into(),
            ],
            reasoning: String::new(),
            tool_calls: Vec::new(),
            delay_per_chunk_ms: 100,
            fail_with: None,
            ..Default::default()
        }]);
        let cfg = AgentConfig::for_workspace(dir.clone());
        let rt = AgentRuntime::with_backend(cfg, Arc::new(mock))?;
        let sid = rt.new_session().await;

        let rt_c = rt.clone();
        let sid_c = sid.clone();
        let h = tokio::spawn(async move {
            rt_c.run_turn_request(TurnRequest::new(&sid_c, "long stream"))
                .await
                .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        let t_cancel = Instant::now();
        let signalled = rt.cancel_turn(&sid, None).await;
        let out = h.await?;
        let cancel_ms = t_cancel.elapsed().as_secs_f64() * 1000.0;

        // Simulate crash mid-tool and restart cleanly
        let now = Utc::now().to_rfc3339();
        rt.tool_ctx.store.turn_run_upsert(&TurnRunRecord {
            turn_id: "b10_crashed".into(),
            input_id: "input_b10_crashed".into(),
            output_id: "output_b10_crashed".into(),
            session_id: sid.clone(),
            state: TurnState::ExecutingTool,
            user_input: "write file".into(),
            executed_side_effects: vec!["write_file(WorkspaceFile)".into()],
            error_message: None,
            started_at: now.clone(),
            updated_at: now,
        })?;
        let mock2 = MockInferenceBackend::echo_mode();
        let mock2_h = mock2.clone();
        let rt2 =
            AgentRuntime::with_backend(AgentConfig::for_workspace(dir.clone()), Arc::new(mock2))?;
        let recovered = rt2.recovered_interrupted.len() == 1 && mock2_h.recorded_calls().is_empty();
        rows.push(BenchRow {
            id: "B10".into(),
            scenario: "Cancel mid-stream + Crash recovery".into(),
            backend: "mock".into(),
            variant: "v0.2_lifecycle".into(),
            tool_count: 0,
            tool_schema_tokens: 0,
            prompt_tokens: 0,
            completion_tokens: 0,
            ttft_ms: cancel_ms,
            total_latency_ms: cancel_ms,
            decode_tps: 0.0,
            compression_ratio: None,
            success: signalled && out.state == TurnState::Cancelled && recovered,
            notes: format!(
                "cancel_latency={cancel_ms:.1}ms, recovered_interrupted={}, replayed_side_effects=0",
                rt2.recovered_interrupted.len()
            ),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    Ok(rows)
}

async fn run_live_suite(api_base: &str, nine_core_base: &str) -> Result<Vec<BenchRow>> {
    let mut rows = Vec::new();
    let reg = ToolRegistry::with_default_tools();

    let base_client = ClientConfig {
        api_base: api_base.to_string(),
        nine_core_base: nine_core_base.to_string(),
        temperature: 0.0,
        max_tokens: 256,
        reasoning_effort: "low".to_string(),
        ..Default::default()
    };

    let probe = NineCoreBackend::new(nine_core_client::LlmClient::new(base_client.clone())?);
    let tel = probe.fetch_telemetry().await;
    if !tel.connected {
        anyhow::bail!("NINE-Core at {nine_core_base} is offline; cannot run live benchmarks.");
    }
    eprintln!(
        "[LIVE] Connected to NINE-Core: model={} profile={} ctx={} GPU0={:.0}/{:.0}MiB ({:.0}C) GPU1={:.0}/{:.0}MiB ({:.0}C)",
        tel.model_name,
        tel.profile,
        tel.ctx,
        tel.gpu0_vram_used_mib,
        tel.gpu0_vram_total_mib,
        tel.gpu0_temp_c,
        tel.gpu1_vram_used_mib,
        tel.gpu1_vram_total_mib,
        tel.gpu1_temp_c
    );

    // Live B01: Simple Japanese chat (AllTools vs Auto vs Chat)
    let b01_prompt = "こんにちは。一言だけ挨拶してください。";
    for (variant, mode) in [
        ("v0.1_all_tools", ExecutionMode::AllTools),
        ("v0.2_auto", ExecutionMode::Auto),
        ("v0.2_chat", ExecutionMode::Chat),
    ] {
        let dir = make_temp_ws("live_b01");
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.client = base_client.clone();
        cfg.client.max_tokens = 64;
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = mode;
        let rt = AgentRuntime::new(cfg)?;
        let sid = rt.new_session().await;
        let (tc, stoks) = schema_stats_for(&reg, mode, b01_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b01_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        rows.push(BenchRow {
            id: "B01".into(),
            scenario: "Simple Japanese chat".into(),
            backend: "live-nine-core".into(),
            variant: variant.into(),
            tool_count: tc,
            tool_schema_tokens: stoks,
            prompt_tokens: out.timings.prompt_n as usize,
            completion_tokens: out.timings.predicted_n as usize,
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: out.state == TurnState::Completed && !out.final_text.trim().is_empty(),
            notes: format!(
                "ttft={:.1}ms, reply_len={} chars",
                out.timings.ttft_ms,
                out.final_text.chars().count()
            ),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Live B02: Single file read (AllTools vs Auto)
    let b02_prompt = "src/alpha.rs を read_file ツールで読み込み、定義されている関数名とポート番号を簡潔に答えてください。";
    for (variant, mode) in [
        ("v0.1_all_tools", ExecutionMode::AllTools),
        ("v0.2_auto", ExecutionMode::Auto),
    ] {
        let dir = make_temp_ws("live_b02");
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.client = base_client.clone();
        cfg.client.max_tokens = 256;
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = mode;
        let rt = AgentRuntime::new(cfg)?;
        let sid = rt.new_session().await;
        let (tc, stoks) = schema_stats_for(&reg, mode, b02_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b02_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ok = out.state == TurnState::Completed
            && out.final_text.contains("compute_port")
            && out.final_text.contains("8080");
        rows.push(BenchRow {
            id: "B02".into(),
            scenario: "Single file read".into(),
            backend: "live-nine-core".into(),
            variant: variant.into(),
            tool_count: tc,
            tool_schema_tokens: stoks,
            prompt_tokens: out.timings.prompt_n as usize,
            completion_tokens: out.timings.predicted_n as usize,
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: ok,
            notes: format!("steps={}, accurate={ok}", out.steps),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Live B03: Multi-file search (Auto)
    let b03_prompt =
        "grep_search を使ってワークスペース内から NINE_BENCH_TOKEN_42 が含まれるファイル名を見つけて答えてください。";
    {
        let dir = make_temp_ws("live_b03");
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.client = base_client.clone();
        cfg.client.max_tokens = 256;
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = ExecutionMode::Auto;
        let rt = AgentRuntime::new(cfg)?;
        let sid = rt.new_session().await;
        let (tc, stoks) = schema_stats_for(&reg, ExecutionMode::Auto, b03_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b03_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ok = out.state == TurnState::Completed && out.final_text.contains("beta.rs");
        rows.push(BenchRow {
            id: "B03".into(),
            scenario: "Multi-file search".into(),
            backend: "live-nine-core".into(),
            variant: "v0.2_auto".into(),
            tool_count: tc,
            tool_schema_tokens: stoks,
            prompt_tokens: out.timings.prompt_n as usize,
            completion_tokens: out.timings.predicted_n as usize,
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: ok,
            notes: format!("steps={}, found_beta={ok}", out.steps),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Live B04: Small code edit (Coding)
    let b04_prompt =
        "src/alpha.rs を read_file で確認した上で、edit_file を使って 8080 を 9090 に変更してください。";
    {
        let dir = make_temp_ws("live_b04");
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.client = base_client.clone();
        cfg.client.max_tokens = 384;
        cfg.approval_mode = ApprovalMode::AutoEdit;
        cfg.execution_mode = ExecutionMode::Coding;
        let rt = AgentRuntime::new(cfg)?;
        let sid = rt.new_session().await;
        let (tc, stoks) = schema_stats_for(&reg, ExecutionMode::Coding, b04_prompt);
        let t0 = Instant::now();
        let out = rt
            .run_turn_request(TurnRequest::new(&sid, b04_prompt))
            .await?;
        let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let edited = std::fs::read_to_string(dir.join("src").join("alpha.rs"))
            .unwrap_or_default()
            .contains("9090");
        rows.push(BenchRow {
            id: "B04".into(),
            scenario: "Small code edit".into(),
            backend: "live-nine-core".into(),
            variant: "v0.2_coding".into(),
            tool_count: tc,
            tool_schema_tokens: stoks,
            prompt_tokens: out.timings.prompt_n as usize,
            completion_tokens: out.timings.predicted_n as usize,
            ttft_ms: out.timings.ttft_ms,
            total_latency_ms: wall_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: out.state == TurnState::Completed && edited,
            notes: format!(
                "steps={}, edited_9090={edited}, checkpoints={}",
                out.steps,
                rt.checkpoints().len()
            ),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Live B10: Mid-stream cancellation on live NINE-Core generation
    {
        let dir = make_temp_ws("live_b10");
        let mut cfg = AgentConfig::for_workspace(dir.clone());
        cfg.client = base_client.clone();
        cfg.client.max_tokens = 512;
        cfg.approval_mode = ApprovalMode::FullAuto;
        cfg.execution_mode = ExecutionMode::Chat;
        let rt = AgentRuntime::new(cfg)?;
        let sid = rt.new_session().await;
        let rt_c = rt.clone();
        let sid_c = sid.clone();
        let h = tokio::spawn(async move {
            rt_c.run_turn_request(TurnRequest::new(
                &sid_c,
                "Rust の所有権システムについて詳しく10段落で説明してください。",
            ))
            .await
        });
        tokio::time::sleep(Duration::from_millis(600)).await;
        let t_cancel = Instant::now();
        let signalled = rt.cancel_turn(&sid, None).await;
        let out = h.await??;
        let cancel_ms = t_cancel.elapsed().as_secs_f64() * 1000.0;
        rows.push(BenchRow {
            id: "B10".into(),
            scenario: "Live mid-stream cancel".into(),
            backend: "live-nine-core".into(),
            variant: "v0.2_cancel".into(),
            tool_count: 0,
            tool_schema_tokens: 0,
            prompt_tokens: out.timings.prompt_n as usize,
            completion_tokens: out.timings.predicted_n as usize,
            ttft_ms: cancel_ms,
            total_latency_ms: cancel_ms,
            decode_tps: out.timings.predicted_per_second,
            compression_ratio: None,
            success: signalled && out.state == TurnState::Cancelled,
            notes: format!(
                "live_cancel_latency={cancel_ms:.1}ms, state={:?}",
                out.state
            ),
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    Ok(rows)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mut mode = "mock".to_string();
    let mut api_base = "http://127.0.0.1:9191/v1".to_string();
    let mut nine_core_base = "http://127.0.0.1:9191".to_string();
    let mut json_only = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" if i + 1 < args.len() => {
                mode = args[i + 1].clone();
                i += 2;
            }
            "--api-base" if i + 1 < args.len() => {
                api_base = args[i + 1].clone();
                i += 2;
            }
            "--nine-core-base" if i + 1 < args.len() => {
                nine_core_base = args[i + 1].clone();
                i += 2;
            }
            "--json" => {
                json_only = true;
                i += 1;
            }
            _ => i += 1,
        }
    }

    let rows = match mode.as_str() {
        "mock" => run_mock_suite().await?,
        "live" => run_live_suite(&api_base, &nine_core_base).await?,
        "both" => {
            let mut all = run_mock_suite().await?;
            match run_live_suite(&api_base, &nine_core_base).await {
                Ok(live) => all.extend(live),
                Err(e) => eprintln!("[WARN] Skipping live suite: {e}"),
            }
            all
        }
        other => anyhow::bail!("Unknown --mode '{other}'. Expected mock | live | both"),
    };

    if json_only {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    println!("| ID | Scenario | Backend | Variant | Tools | Schema Tok | Prompt Tok | Comp Tok | TTFT (ms) | Wall (ms) | TPS | Ratio | OK | Notes |");
    println!("|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|---|");
    for r in &rows {
        let ratio = r
            .compression_ratio
            .map(|v| format!("{:.2}x", 1.0 / v.max(0.001)))
            .unwrap_or_else(|| "-".into());
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {:.1} | {:.1} | {:.1} | {} | {} | {} |",
            r.id,
            r.scenario,
            r.backend,
            r.variant,
            r.tool_count,
            r.tool_schema_tokens,
            r.prompt_tokens,
            r.completion_tokens,
            r.ttft_ms,
            r.total_latency_ms,
            r.decode_tps,
            ratio,
            if r.success { "PASS" } else { "FAIL" },
            r.notes
        );
    }

    let failures = rows.iter().filter(|r| !r.success).count();
    if failures > 0 {
        anyhow::bail!("{failures} benchmark scenario(s) failed!");
    }
    Ok(())
}
