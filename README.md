# Project NINE-Agent (v0.2.0 / `feat/v0.3.0-integration`)

**Project NINE-Core**（Windows 11 + NVIDIA デュアル GPU 向けローカル推論エンジン）および任意の OpenAI 互換 API と連携する、**Windows ネイティブ Rust 製ローカル AI コーディングエージェント環境**です。

単一ネイティブバイナリ `nine-agent.exe`（9 Crate Cargo Workspace）で、Desktop Web IDE・スマホ対応 PWA・Ratatui TUI・ヘッドレス CLI・永続記憶・ハイブリッド RAG（RRF）・ファイル添付/解析/知識登録（モデル重み未更新）・構造化コンテキスト管理・Blender 3D Maker 連携・**83 種の組み込みツール**を提供します。

---

## 主な機能（実装・検証済み）

### v0.2.0 Reliability Release 基盤
1. **セッション完全分離（P0 解消）**:
   - 共有 `active_session_id` に依存する実行モデルを廃止し、明示的な `TurnRequest { session_id, turn_id, user_input, client_id, execution_mode }` を導入。
   - セッション単位の実行ロックと、ワークスペースファイル / デスクトップ / ブラウザ用の独立した共有リソースロックを分離。PC とスマホの同時送信・推論中のセッション切替/削除でも混入や巻き戻りが発生しません。
2. **構造化コンテキスト管理 (`crates/nine-context`, P0 解消）**:
   - 先頭文字数切捨てを廃止し、バージョン管理付き `StructuredSummary`（仕様変更の新旧履歴・却下済み案・数値パラメータ・変更ファイル保持）へ刷新。
   - `assistant(tool_calls)` と `tool` 応答を不可分グループとして保護し、圧縮・整理前にすべての原文を SQLite `archived_messages` に永続化（`context_retrieve` ツールおよび `GET /api/archive/{id}` で再取得可能）。
   - 60%（予防的ツール出力整理）/ 75%（履歴圧縮）/ 90%（強制予算調整）のトークン予算制御（保守的 CJK 対応推定、`is_estimated: true` を明示）。
3. **永続化信頼性とエラー通知（P0 解消）**:
   - SQLite WAL + `PRAGMA busy_timeout = 5000` + 一時的ロックへの指数バックオフ再試行、スキーママイグレーション（`v1 → v2 → v3`）前の自動バックアップ（`.bak_v*`）。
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

### Project NINE / Sept — Knowledge & Skill Architecture v1.0（`feat/v0.3.0-integration`）
- **Sept（セプト）プロファイル**（`crates/nine-agent-core/src/sept.rs`）：既存リポジトリ・API・Crate 名を変更せず、表示名/人格/指示プロファイル（`.nine-agent/agents/sept/`）を分離導入。承認ポリシー変更は不可。
- **ストリーミング分割アップロード & 専門解析基盤**（`sept_routes.rs`, `analyzers.rs`）：4 MiB チャンク・最大 128 MiB 再開可能アップロード、ストリーミング SHA-256、マジックバイト実行ファイル拒否、ZIP-Slip/爆弾防御、コードシンボルチャンキング、隔離読取専用 Blender 解析 (`--factory-startup --disable-autoexec`)、`trimesh` CAD/3D 解析（実測/推定分離）、`ffprobe` メディア解析、画像 RGB/EXIF/正直 OCR 判定。
- **Knowledge Base v4 & RRF Hybrid RAG**（`knowledge.rs`）：スキーマ `v3 → v4` 自動バックアップ付きマイグレーション、FTS5 + CJK 256 次元 + OpenVINO NPU 384 次元ニューラル埋め込み（`NINE-Core /nine/embeddings`）+ エンティティの RRF (`k=60`) 融合、必須 `Citation` 出典、`<untrusted_reference>` XML 隔離、ワークスペース分離、完全カスケード削除。
- **記憶階層 & 経験学習**（`experience.rs`）：6 認知記憶層、`memory_update` / `memory_forget` / `memory_conflicts`、正規化エラー署名による反復エラー検知と検証済み修正の検索。
- **Dynamic Skill System & 自己検証ループ**（`skills.rs`, `evaluation.rs`）：`skills/<id>/` 階層・段階的開示（概要検索→必要時のみ `SKILL.md` 読込）・`draft → active` ライフサイクル・権限昇格拒否・`.revisions/` ロールバック、`Plan→Execute→Observe→Evaluate→Diagnose→Repair→Verify→Record` 評価ループ、**合計 83 ツール**。
- **Desktop / Mobile / TUI 管理UI**：スキル管理・経験学習・記憶矛盾・KB v4 ステータスを統合（スラッシュコマンド `/sept`, `/skills`, `/exp`, `/kb`, `/attach` 対応）。

詳細ドキュメント：[SEPT.md](docs/SEPT.md) / [ATTACHMENTS.md](docs/ATTACHMENTS.md) / [FILE_ANALYZERS.md](docs/FILE_ANALYZERS.md) / [MULTIMODAL.md](docs/MULTIMODAL.md) / [KNOWLEDGE_BASE.md](docs/KNOWLEDGE_BASE.md) / [RAG.md](docs/RAG.md) / [SKILLS.md](docs/SKILLS.md) / [EXPERIENCE_LEARNING.md](docs/EXPERIENCE_LEARNING.md) / [SECURITY.md](docs/SECURITY.md) / [KNOWLEDGE_RESULTS.md](docs/benchmarks/KNOWLEDGE_RESULTS.md)

### `feat/v0.3.0-integration` 追加機能（`Cargo.toml` バージョンは `0.2.0` 据え置き）
8. **クロスデバイス承認 UI（PC ⇔ スマホ同期）**:
   - HTTP 承認 API（`GET /api/approvals`, `POST /api/approvals/{request_id}`, `DELETE /api/approvals/always/{tool_name}`）および `interactive_approvals` 切替を追加。
   - スマホ PWA にボトムシート承認 UI・グローバル通知ストリップ・`🛡 承認` タブを実装し、PC で発生した承認要求をスマホから承認/拒否可能（単回消費・TTL 付き・常時許可リスト取消対応）。
9. **オフライン GFM Markdown レンダラー & 折りたたみツールログ**:
   - 依存ゼロ・XSS 安全な [`markdown.js`](crates/nine-web/assets/markdown.js) を PC / スマホ双方に統合（GFM テーブル、diff 色分け、ストリーミング中の未閉鎖コードブロック対応、非 HTTPS LAN 対応 1 クリックコピー）。
   - ツール実行ログを `<details>` 折りたたみカード化（1 行引数プレビュー、成功時自動閉じ・エラー/成果物時自動展開、一括展開/折りたたみ、画像・`<video>`・ダウンロードプレビュー）。
10. **クリーンルーム Rust Blender 3D Maker 連携（7 ツール）**:
    - 外部 Blender CLI (`blender -b`) をサブプロセス実行する MIT クリーンルーム実装（GPL-3.0 コード混入なし、詳細は [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md)）。
    - `.blend` シーン維持、ジオメトリ検証・自動修復、レンダリング、`.glb`/`.gltf`/`.stl`/`.ply`/`.obj`/`.blend` 出力、マルチフォーマット `/api/artifacts/{filename}`（`?download=1` 対応）。
11. **ローカルファースト SQLite v3 ハイブリッド RAG（6 ツール）**:
    - `rag_documents` / `rag_chunks` / `rag_chunks_fts` をスキーマ v3 として追加（構造認識チャンキング、内容ハッシュ重複抑止、CJK bigram+trigram + ASCII 単語の 256 次元 L2 正規化ベクトル + FTS5 BM25 ハイブリッド検索）。
    - `/rag [status|search|clear]` スラッシュコマンド、`/api/rag/*` API、PC / スマホ双方の `📚 RAG ナレッジベース` パネル、トークン予算上限付き自動コンテキスト注入（最大 1,000 トークン、`min_score = 0.25`）。
12. **ファイル添付・解析・知識学習（`file_intel.rs`, `analyze_file` / `learn_file`）**:
    - コード・文書・Markdown・CSV/TSV・JSON・HTML・Office (`.docx`/`.xlsx`/`.pptx`)・PDF（純 Rust `FlateDecode` 対応・スキャン PDF 明示検出）・画像 (Vision `image_url` マルチモーダル送信)・3D/GGUF (`.stl`/`.glb`/`.obj`/`.gguf`/`.blend`) に対応。
    - PC Web IDE (`📎 添付` / D&D / `Ctrl+V` 画像貼付) とスマホ PWA (`📎` ファイル/カメラ選択) 双方から添付・解析・RAG 学習が可能。外部 LoRA/QLoRA 学習用 SFT JSONL 出力 (`GET /api/rag/export`) にも対応（読み取り専用 GGUF 重み自体の勾配更新は行いません）。
13. **キルスイッチ & 流体ストレッチ UI**:
    - `POST /api/system/cancel-all`（全セッション実行中ターン即中断＋承認待ち拒否）および `POST /api/system/shutdown`（`mode: "agent_only" | "all"`、認証保護・graceful shutdown）を PC / スマホ双方へ実装。
    - Desktop IDE（`clamp(...)` 可変 3 ペイン・1220px 以下ドロワー化）およびスマホ PWA（狭幅〜タブレット自動マルチカラム）をウィンドウサイズ追従型レイアウトに最適化。

---

## 機能ステータス（実装済み vs 条件付き・未実装）

| 機能 | ステータス | 補足 |
|---|---|---|
| Desktop Web IDE (`127.0.0.1:9195`) / Mobile PWA (`0.0.0.0:9196`) / Ratatui TUI / Headless `exec` | **実装・検証済み** | 4 インターフェースすべて最新機能対応 |
| セッション分離・構造化要約・SQLite v3 保護・WS 再同期・中断/復旧・動的ツール選択 | **実装・検証済み** | 39 自動テスト合格（B01–B10 ベンチマークは v0.2.0 時点計測） |
| クロスデバイス承認 UI・GFM Markdown・折りたたみログ | **実装・検証済み** | Node.js XSS/構文検証・HTTP 承認 API 統合テスト合格 |
| 53+ → **83 種のネイティブ Rust ツール**（FS/Patch/Git/Shell/Win32 PC-Use/CDP Browser/Research・RAG・知識登録/Memory/Context/MCP/NINE-Core/Blender 3D/Sept・Skills・Experience・Eval） | **実装・検証済み** | 50/50 自動テスト合格（実データ `Kohaku_*.blend` 読取専用検証含む）。Win32 画面撮影は `WinDisc` 時に明示エラー返却。Blender ツールはローカル Blender 必須 |
| ローカルファースト SQLite v4 ハイブリッド RRF RAG | **実装・検証済み** | 256 次元特徴ハッシュはオフライン軽量フォールバック（日英クロスリンガル R@5 `0.08`）。`NINE-Core` OpenVINO NPU `all-MiniLM-L6-v2`＋適応型再ランク時は 100 クエリで R@5 `0.88`（クロスリンガル `0.80`、同義語 `1.00`、CUDA VRAM `0 MiB`） |
| クリーンルーム手続き型キャラクタースキル (`skills/procedural-character-modeling/`) | **実装・検証済み** | `Kohaku_*.blend` 非複製で夏毛/白狐/冬毛/七尾/九尾を新規 Blender シーンから生成・検証済み（[KOHAKU_CHALLENGE.md](docs/benchmarks/KOHAKU_CHALLENGE.md)） |
| NINE-Core 動的プロファイル切替（`InferencePolicy`） | **実験的（デフォルト無効）** | モデル再読込を伴うため手動切替を推奨。オプトイン設定で利用可能 |
| 正確な GGUF トークンカウント / サーバー側スロット強制キャンセル / 同時マルチスロット推論 | **NINE-Core 側未実装** | 要件を [`docs/NINE_CORE_REQUIREMENTS.md`](docs/NINE_CORE_REQUIREMENTS.md) に分離記録。現状は保守的推定＋クライアント側ストリーム切断で安全動作 |

---

## 53 種類のネイティブ Rust ツール

- **Core メタツール (3)**: `tool_search`, `tool_enable_category`, `context_retrieve`（アーカイブ済み原文の再取得）
- **ファイル操作・パッチ・Undo・解析 (8)**: `read_file`, `write_file`, `edit_file`, `apply_patch`, `list_dir`, `find_files`, `grep_search`, `analyze_file`（編集前に SQLite 永続チェックポイントを自動保存し `/undo` で復元可能。ワークスペース外書き込みは常に拒否）
- **Git (3)**: `git_status`, `git_diff`, `git_log`
- **シェル (1)**: `run_command`（PowerShell、タイムアウト・キャンセル時 `.kill_on_drop(true)`・破壊的コマンド拒否リスト付き）
- **Windows PC-Use (7)**: `pc_screenshot`, `pc_list_windows`, `pc_focus_window`, `pc_mouse`, `pc_keyboard`, `pc_clipboard`, `pc_ui_tree`
- **Pure-Rust CDP ブラウザ & Web (9)**: `browser_launch`, `browser_navigate`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_eval_js`, `browser_screenshot`, `browser_close`, `web_fetch`（ユーザーの通常 Chrome/Edge プロファイルに一切触れず隔離一時プロファイルを使用）
- **Research / ハイブリッド RAG・Web 調査・学習 (7)**: `web_search`, `rag_ingest_local`, `rag_ingest_web`, `rag_research`, `rag_search`, `rag_manage`, `learn_file`
- **永続記憶 (4)**: `memory_store`, `memory_search`, `memory_list`, `memory_delete`
- **NINE-Core 制御 (2)**: `nine_core_status`, `nine_core_switch_profile`
- **MCP クライアント (2)**: `mcp_list_tools`, `mcp_call_tool`（`.nine-agent/mcp.json` の外部 stdio MCP サーバーと連携）
- **Maker / Blender 3D (7)**: `blender_info`, `blender_execute`, `blender_validate_geometry`, `blender_repair_geometry`, `blender_render`, `blender_export`, `blender_scene_reset`

---

## アーキテクチャ（9 Crate Cargo Workspace）

```text
NINE-Agent/
├── Cargo.toml                  # Workspace v0.2.0 (Rust 2021)
├── crates/
│   ├── nine-protocol/          # TurnRequest, TurnState, ExecutionMode, EventEnvelope, NineError, MemoryScope
│   ├── nine-memory/            # SQLite WAL+FTS5, v1->v2->v3 マイグレーション+バックアップ, 記憶/RAG/セッション/アーカイブ/チェックポイント
│   ├── nine-context/           # StructuredSummary, 60/75/90% トークン予算, ツール呼び出し不可分グループ, 原文アーカイブ
│   ├── nine-core-client/       # InferenceBackend (NineCore / OpenAI / Mock), キャンセル対応 SSE, InferencePolicy
│   ├── nine-tools/             # 53 ツール (Blender 3D / ハイブリッド RAG / file_intel 含む), 動的カテゴリ選択 & Arc スキーマキャッシュ, 永続チェックポイント
│   ├── nine-agent-core/        # AgentRuntime, EventHub(seq+2048リング), セッション分離ロック, 承認TTL, RAG自動注入, 全中断・復旧
│   ├── nine-tui/               # Ratatui TUI (RAII 端末復元, Lag 復旧, Ctrl+X 中断)
│   ├── nine-web/               # Axum Desktop IDE & Mobile PWA (markdown.js, 折りたたみログ, 承認/RAG/ファイル/キルスイッチ API, 流体レスポンシブ UI)
│   └── nine-cli/               # 統一バイナリ `nine-agent.exe` + シークレットマスク付き JSON ログ + doctor
├── docs/                       # 設計書・監査・ベンチマーク・NINE-Core 要件
├── scripts/                    # build.ps1, check.ps1, run_tests.ps1, run_benchmarks.ps1, launch_*.ps1, stop_agents.ps1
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
- [Blender 解析・手続き型生成 (`docs/BLENDER.md`)](docs/BLENDER.md)
- [Kohaku Challenge 検証 (`docs/benchmarks/KOHAKU_CHALLENGE.md`)](docs/benchmarks/KOHAKU_CHALLENGE.md)
- [Hard Roast 監査 (`docs/HARD_ROAST_AUDIT.md`)](docs/HARD_ROAST_AUDIT.md)
- [設計判断記録 (`docs/DECISIONS.md`)](docs/DECISIONS.md)
- [テスト結果 (`docs/TEST_RESULTS.md`)](docs/TEST_RESULTS.md)
- [次期アクション (`docs/NEXT_ACTION.md`)](docs/NEXT_ACTION.md)
- [ステータス一覧 (`STATUS.md`)](STATUS.md)
- [変更履歴 (`CHANGELOG.md`)](CHANGELOG.md)
