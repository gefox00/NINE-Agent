# Project NINE-Agent (v0.2.0 Reliability Release)

**Project NINE-Core**（Windows 11 + NVIDIA デュアル GPU 向けローカル推論エンジン）および任意の OpenAI 互換 API と連携する、**Windows ネイティブ Rust 製ローカル AI コーディングエージェント環境**です。

単一ネイティブバイナリ `nine-agent.exe`（9 Crate Cargo Workspace）で、Desktop Web IDE・スマホ対応 PWA・Ratatui TUI・ヘッドレス CLI・永続記憶・構造化コンテキスト管理・38 種の組み込みツールを提供します。

---

## v0.2.0 Reliability Release の主な強化点（実装・検証済み）

1. **セッション完全分離（P0 解消）**:
   - 共有 `active_session_id` に依存する実行モデルを廃止し、明示的な `TurnRequest { session_id, turn_id, user_input, client_id, execution_mode }` を導入。
   - セッション単位の実行ロックと、ワークスペースファイル / デスクトップ / ブラウザ用の独立した共有リソースロックを分離。PC とスマホの同時送信・推論中のセッション切替/削除でも混入や巻き戻りが発生しません。
2. **構造化コンテキスト管理 (`crates/nine-context`, P0 解消）**:
   - 先頭文字数切捨てを廃止し、バージョン管理付き `StructuredSummary`（仕様変更の新旧履歴・却下済み案・数値パラメータ・変更ファイル保持）へ刷新。
   - `assistant(tool_calls)` と `tool` 応答を不可分グループとして保護し、圧縮・整理前にすべての原文を SQLite `archived_messages` に永続化（`context_retrieve` ツールおよび `GET /api/archive/{id}` で再取得可能）。
   - 60%（予防的ツール出力整理）/ 75%（履歴圧縮）/ 90%（強制予算調整）のトークン予算制御（保守的 CJK 対応推定、`is_estimated: true` を明示）。
3. **永続化信頼性とエラー通知（P0 解消）**:
   - SQLite WAL + `PRAGMA busy_timeout = 5000` + 一時的ロックへの指数バックオフ再試行、スキーママイグレーション（v1 → v2）前の自動バックアップ（`.bak_v*`）。
   - 型付き `MemoryError` と保存失敗時の `AgentEvent::PersistenceFailed` / `unsaved` フラグ通知を実装（サイレント握り潰しを撤廃）。
4. **WebSocket 再同期・欠落復旧（P0 解消）**:
   - `EventHub` に単調増加 `seq` と 2,048 イベントのリプレイリングを導入。`RecvError::Lagged` 時に転送タスクを終了せずリプレイまたは `ResyncRequired` を配信。
   - 35ms / 512B テキスト差分コアレッシング（重要イベント前に即時フラッシュ）、20 秒 Ping ハートビート、指数バックオフ再接続＋`?last_seq=` 再同期、XSS 対策 (`escHtml`)。
5. **中断ライフサイクルと安全なクラッシュ復旧（P1）**:
   - 明示的な `TurnState` ライフサイクル、`CancellationToken` による LLM ストリーム・承認待ち・子プロセス（`.kill_on_drop(true)`）の即時中断（実機 0.3ms）。
   - 異常終了後に未完了ターンを `Interrupted` として復元し、実行済み副作用を自動再実行しません。
6. **動的ツール選択（P1）**:
   - 11 カテゴリ・8 実行モード（`auto`, `chat`, `coding`, `research`, `desktop`, `maker`, `maintenance`, `all_tools`）と `Arc` スキーマキャッシュ。
   - 実機 NINE-Core の単純な日本語チャット（B01）で **プロンプトトークン -91.0% / TTFT 6.24× 高速化**、ファイル読み取り（B02）で **総レイテンシ -39.6%** を実測。実行途中の `tool_search` / `tool_enable_category` 拡張に対応しつつ、承認ポリシーは一切緩和しません。
7. **NINE-Core ネイティブ連携・記憶階層・観測性（P1）**:
   - `InferenceBackend` トレイト（`NineCoreBackend` / `OpenAICompatibleBackend` / `MockInferenceBackend`）、モデル保持付きプロファイル切替（全 9 プロファイル対応）、クールダウン/ヒステリシス付き `InferencePolicy`（オプトイン）。
   - 6 スコープ記憶（`global`/`user`/`workspace`/`project`/`session`/`temporary`）、重複抑止・旧仕様の自動 supersede・トークン予算付き pinned 注入。
   - シークレット自動マスク付きローテーション JSON ログ（`.nine-agent/logs/nine_agent.log`）と拡張 `nine-agent doctor`。

---

## 機能ステータス（実装済み vs 条件付き・未実装）

| 機能 | ステータス | 補足 |
|---|---|---|
| Desktop Web IDE (`127.0.0.1:9195`) / Mobile PWA (`0.0.0.0:9196`) / Ratatui TUI / Headless `exec` | **実装・検証済み** | 4 インターフェースすべて v0.2.0 対応 |
| セッション分離・構造化要約・SQLite 保護・WS 再同期・中断/復旧・動的ツール選択 | **実装・検証済み** | 32 自動テスト + B01–B10 ベンチマーク合格 |
| 38 種のネイティブ Rust ツール（FS/Patch/Git/Shell/Win32 PC-Use/CDP Browser/Memory/Context/MCP/NINE-Core） | **実装・検証済み** | Win32 画面撮影はロック中/切断セッション (`WinDisc`) 時に明示的エラーを返却 |
| NINE-Core 動的プロファイル切替（`InferencePolicy`） | **実験的（デフォルト無効）** | モデル再読込を伴うため手動切替を推奨。オプトイン設定で利用可能 |
| 正確な GGUF トークンカウント / サーバー側スロット強制キャンセル / 同時マルチスロット推論 | **NINE-Core 側未実装** | 要件を [`docs/NINE_CORE_REQUIREMENTS.md`](docs/NINE_CORE_REQUIREMENTS.md) に分離記録。現状は保守的推定＋クライアント側ストリーム切断で安全動作 |
| ベクトル埋め込み記憶検索 | **計画外（保留）** | 現状はスコープ付き SQLite FTS5 BM25 + 日本語 `LIKE` フォールバックを採用 |

---

## 38 種類のネイティブ Rust ツール

- **Core メタツール (3)**: `tool_search`, `tool_enable_category`, `context_retrieve`（アーカイブ済み原文の再取得）
- **ファイル操作・パッチ・Undo (7)**: `read_file`, `write_file`, `edit_file`, `apply_patch`, `list_dir`, `find_files`, `grep_search`（編集前に SQLite 永続チェックポイントを自動保存し `/undo` で復元可能。ワークスペース外書き込みは常に拒否）
- **Git (3)**: `git_status`, `git_diff`, `git_log`
- **シェル (1)**: `run_command`（PowerShell、タイムアウト・キャンセル時 `.kill_on_drop(true)`・破壊的コマンド拒否リスト付き）
- **Windows PC-Use (7)**: `pc_screenshot`, `pc_list_windows`, `pc_focus_window`, `pc_mouse`, `pc_keyboard`, `pc_clipboard`, `pc_ui_tree`
- **Pure-Rust CDP ブラウザ & Web (9)**: `browser_launch`, `browser_navigate`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_eval_js`, `browser_screenshot`, `browser_close`, `web_fetch`（ユーザーの通常 Chrome/Edge プロファイルに一切触れず隔離一時プロファイルを使用）
- **永続記憶 (4)**: `memory_store`, `memory_search`, `memory_list`, `memory_delete`
- **NINE-Core 制御 (2)**: `nine_core_status`, `nine_core_switch_profile`
- **MCP クライアント (2)**: `mcp_list_tools`, `mcp_call_tool`（`.nine-agent/mcp.json` の外部 stdio MCP サーバーと連携）

---

## アーキテクチャ（9 Crate Cargo Workspace）

```text
NINE-Agent/
├── Cargo.toml                  # Workspace v0.2.0 (Rust 2021)
├── crates/
│   ├── nine-protocol/          # TurnRequest, TurnState, ExecutionMode, EventEnvelope, NineError, MemoryScope
│   ├── nine-memory/            # SQLite WAL+FTS5, v1->v2 マイグレーション+バックアップ, 記憶/セッション/アーカイブ/チェックポイント
│   ├── nine-context/           # StructuredSummary, 60/75/90% トークン予算, ツール呼び出し不可分グループ, 原文アーカイブ
│   ├── nine-core-client/       # InferenceBackend (NineCore / OpenAI / Mock), キャンセル対応 SSE, InferencePolicy
│   ├── nine-tools/             # 38 ツール, 動的カテゴリ選択 & Arc スキーマキャッシュ, 永続チェックポイント
│   ├── nine-agent-core/        # AgentRuntime, EventHub(seq+2048リング), セッション分離ロック, 承認TTL, 復旧
│   ├── nine-tui/               # Ratatui TUI (RAII 端末復元, Lag 復旧, Ctrl+X 中断)
│   ├── nine-web/               # Axum Desktop IDE & Mobile PWA (WS コアレッシング, 再同期, 認証)
│   └── nine-cli/               # 統一バイナリ `nine-agent.exe` + シークレットマスク付き JSON ログ + doctor
├── docs/                       # 設計書・監査・ベンチマーク・NINE-Core 要件
├── scripts/                    # build.ps1, run_tests.ps1, run_benchmarks.ps1, launch_*.ps1, stop_agents.ps1
└── .github/workflows/ci.yml    # Windows & Linux 自動品質ゲート
```

---

## クイックスタート

### 1. ビルド・検証・診断

```powershell
cd path\to\NINE-Agent
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
.\target\release\nine-agent.exe doctor
```

### 2. Desktop Web IDE ＋ スマホアクセスサーバーの起動

- **ローカル専用（Desktop IDE のみ、`127.0.0.1:9195`）**:
  ```powershell
  .\target\release\nine-agent.exe --workspace . web
  ```
- **Desktop (`127.0.0.1:9195`) ＋ スマホ LAN サーバー (`0.0.0.0:9196`, 自動トークン認証＋QR)**:
  ```powershell
  .\target\release\nine-agent.exe --workspace . --mode auto-edit --exec-mode auto web --mobile-port 9196
  ```
  または `.\scripts\launch_mobile.ps1 -Workspace "C:\path\to\project" -Mode auto-edit` を使用します。
  > **ネットワーク範囲の注意**: `web` 単体は `127.0.0.1` ループバック限定ですが、`mobile` および `web --mobile-port` は同一 Wi-Fi 内のスマートフォンからアクセスできるよう既定で `0.0.0.0:9196` を待ち受け、ランダム 128-bit トークン認証を強制します。ループバックに制限したい場合は `--mobile-host 127.0.0.1` を指定してください。パブリックインターネットへ直接公開しないでください。

### 3. Ratatui TUI / ヘッドレス実行

```powershell
# TUI (Ctrl+X で推論・ツール中断、Shift+Enter / Ctrl+J で改行、F2 でサイドバー切替)
.\target\release\nine-agent.exe --workspace . tui

# 単発タスク実行（NDJSON イベント出力対応）
.\target\release\nine-agent.exe --workspace . --mode full-auto --exec-mode coding exec "Cargo.toml を確認して要約して" --json
```

### 4. 外部 OpenAI 互換 API への接続

```powershell
.\target\release\nine-agent.exe --api-base http://127.0.0.1:1234/v1 --model your-model tui
```

---

## 安全設計と承認ポリシー

- `suggest`: 読み取り専用（`ReadOnly`）のみ自動実行。ファイル編集（`WorkspaceEdit`）やシステム操作（`SystemExec`）は毎回承認を要求。
- `auto-edit`（デフォルト）: 読み取り＋ワークスペース内ファイル編集（自動 Undo チェックポイント付き）を自動実行。`run_command`・`pc_*`・`browser_*`・`mcp_call_tool`・`nine_core_switch_profile` は毎回承認を要求。
- `full-auto`: 全ツールを自動実行（ワークスペース外書き込み禁止・破壊的 PowerShell コマンド拒否リストは常に有効）。
- 動的ツール選択（`--exec-mode`）は承認ポリシーを一切変更・省略しません。承認要求はセッション紐付け・TTL 付き・単回消費（重複承認不可）です。

---

## ドキュメント一覧

- [アーキテクチャ (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)
- [セッション分離モデル (`docs/SESSION_MODEL.md`)](docs/SESSION_MODEL.md)
- [コンテキスト管理 (`docs/CONTEXT_MANAGER.md`)](docs/CONTEXT_MANAGER.md)
- [永続記憶設計 (`docs/MEMORY.md`)](docs/MEMORY.md)
- [中断・永続化エラー・クラッシュ復旧 (`docs/RECOVERY.md`)](docs/RECOVERY.md)
- [設定・CLI リファレンス (`docs/CONFIGURATION.md`)](docs/CONFIGURATION.md)
- [NINE-Core 連携 (`docs/NINE_CORE_INTEGRATION.md`)](docs/NINE_CORE_INTEGRATION.md)
- [NINE-Core 側への追加要件 (`docs/NINE_CORE_REQUIREMENTS.md`)](docs/NINE_CORE_REQUIREMENTS.md)
- [テスト・検証手順 (`docs/TESTING.md`)](docs/TESTING.md)
- [既知の制約 (`docs/KNOWN_LIMITATIONS.md`)](docs/KNOWN_LIMITATIONS.md)
- [ベンチマーク結果 B01–B10 (`docs/benchmarks/RESULTS.md`)](docs/benchmarks/RESULTS.md)
- [変更履歴 (`CHANGELOG.md`)](CHANGELOG.md)
