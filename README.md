# Project NINE-Agent

**Project NINE-Core**（RTX 4070 Ti SUPER 16GB + RTX 3060 12GB + Core Ultra 9 285K 特化ローカル推論エンジン）をネイティブ駆動する、**Rust 製汎用コーディングエージェント環境**です。

既存の主要 OSS コーディングエージェント（`openai/codex` `codex-rs`、`block/goose`、`anomalyco/opencode`、`cline`）のフロントエンド・コア設計思想を直接ソース解析したうえで統合し、単一ネイティブバイナリ `nine-agent.exe` で以下を提供します。

- **4つの利用インターフェース**:
  1. **Ratatui TUI** (`nine-agent tui` / `NINE-Agent-TUI.bat`): スプリットペイン、色付き Unified Diff、NINE-Core GPU/TPS/DFlash サイドバー (`F2`)、対話型承認バー (`[y]/[a]/[n]`)
  2. **組み込み Desktop Web Coding Agent IDE** (`nine-agent web` / `NINE-Agent-Web.bat`, `127.0.0.1:9195`): Axum + WebSocket による PC ブラウザ / Edge・Chrome `--app` 独立ウィンドウ UI。ワークスペースツリー・コードプレビュー、ストリーミング会話、Diff ビューア、PC-Use/Browser スクリーンショット表示、承認バナー、SQLite 記憶管理、Undo、NINE-Core プロファイル切替、`📱 スマホ接続` QR モーダルを完備
  3. **スマホアクセス用 PWA サーバー & 専用モバイル UI** (`nine-agent mobile` / `NINE-Agent-Mobile.bat`, `0.0.0.0:9196`, `/m`):
     - PC 版 Web IDE（`127.0.0.1:9195`）と**同一の `AgentRuntime` をリアルタイム同期**（スマホからの指示や承認操作が PC 側にも即時反映）
     - 起動時にランダム 128-bit トークンを自動生成し、**QR コード読取ワンタップ自動ログイン（`HttpOnly` Cookie）**・定数時間 Bearer/Cookie 認証で LAN アクセスを安全に保護
     - 親指操作特化の 4 タブ UI（💬 チャット＋音声入力＋承認シート / 🖥 ワンタップ PC ライブ画面撮影・ウィンドウ一覧 / 📁 ファイル・Git Diff・Undo / ⚙ NINE-Core GPU 監視・プロファイル切替・記憶・セッション）＋ PWA ホーム画面追加対応
  4. **ヘッドレス CLI** (`nine-agent exec [--json]` / `doctor` / `tools` / `sessions` / `memory`): Codex `exec` スタイルの自動化・NDJSON イベント出力
- **35 種類のネイティブ Rust ツール**:
  - **ファイル操作・パッチ・Undo (7)**: `read_file`, `write_file`, `edit_file`, `apply_patch` (Codex 形式 `*** Begin Patch` マルチファイル更新), `list_dir`, `find_files` (`.gitignore` 尊重), `grep_search` (正規表現対応)。すべての書き込み・編集・パッチ前に自動チェックポイントを記録し `/undo` で復元可能。ワークスペース外への書き込みは自動ブロック。
  - **Git 操作 (3)**: `git_status`, `git_diff`, `git_log`
  - **シェル実行 (1)**: `run_command` (PowerShell、タイムアウト・出力長上限・破壊的コマンド拒否ガードレール付き)
  - **Windows ネイティブ PC-Use (7)**: `pc_screenshot` (Win32 GDI `BitBlt` → PNG 直接保存), `pc_list_windows`, `pc_focus_window`, `pc_mouse` (`SendInput` 絶対座標移動・クリック・ダブルクリック・右クリック・ホイール), `pc_keyboard` (`SendInput` Unicode 文字列入力 & `ctrl+s`/`alt+tab` 等のショートカット), `pc_clipboard` (Win32 `CF_UNICODETEXT`), `pc_ui_tree` (Windows UI Automation コントロールツリー取得)
  - **Pure-Rust CDP ブラウザ操作 & Web (9)**: ユーザープロファイルを一切触らない隔離一時プロファイルで Chrome/Edge を起動し `tokio-tungstenite` ネイティブ WebSocket で CDP 制御 (`browser_launch`, `browser_navigate`, `browser_snapshot` 番号付き要素抽出, `browser_click`, `browser_type`, `browser_eval_js`, `browser_screenshot`, `browser_close`) + `web_fetch`
  - **永続記憶管理 (4)**: `memory_store`, `memory_search` (SQLite FTS5 BM25 + 日本語 `LIKE` フォールバック), `memory_list`, `memory_delete`。`pinned=true` の記憶やワークスペースの `AGENTS.md` / `CLAUDE.md` / `.nine-agent/skills/*.md` はシステムプロンプトへ自動注入。
  - **NINE-Core 連携 (2)**: `nine_core_status` (GPU VRAM/温度/TPS/DFlash 取得), `nine_core_switch_profile` (`BALANCED` / `FAST_DECODE` / `LONG_CONTEXT` 等への即時切替)
  - **MCP (Model Context Protocol) クライアント (2)**: `.nine-agent/mcp.json` の外部 stdio MCP サーバーに対する `mcp_list_tools`, `mcp_call`

---

## アーキテクチャ（8 Crate Cargo Workspace）

```text
NINE-Agent/
├── Cargo.toml                     # Workspace manifest (Rust edition 2021)
├── crates/
│   ├── nine-protocol/             # 共通イベント・メッセージ・承認・ツール契約 (Codex protocol 由来)
│   ├── nine-memory/               # Bundled SQLite + FTS5 + セッション履歴 + AGENTS.md / skills ローダ
│   ├── nine-core-client/          # OpenAI 互換 SSE ストリーミング (reasoning + tool_calls delta) & NINE-Core 管理API
│   ├── nine-tools/                # 35個のツール実装 (FS/Patch/Git/Shell/Win32 PC-Use/Pure-Rust CDP/Memory/MCP)
│   ├── nine-agent-core/           # ReAct ループ、承認ゲート、/compact コンテキスト圧縮、自動チェックポイント
│   ├── nine-tui/                  # Ratatui スプリットペイン TUI フロントエンド
│   ├── nine-web/                  # Axum HTTP/WebSocket + バイナリ組み込み Web IDE (`include_str!`)
│   └── nine-cli/                  # 統一バイナリ `nine-agent.exe` (`tui`/`web`/`exec`/`doctor`/`tools`/`sessions`/`memory`)
├── scripts/
│   ├── build.ps1                  # Release / Debug ビルド
│   ├── run_tests.ps1              # 全ワークスペーステスト実行
│   └── launch_web.ps1             # NINE-Core 自動起動 + Web IDE 起動 + Edge/Chrome --app ウィンドウ起動
├── NINE-Agent-TUI.bat             # ワンクリック TUI 起動
└── NINE-Agent-Web.bat             # ワンクリック Web Coding Agent IDE 起動
```

---

## クイックスタート

### 1. ビルドとテスト

```powershell
cd path\to\NINE-Agent
.\scripts\build.ps1
.\scripts\run_tests.ps1
```

### 2. 環境診断 (`doctor`)

```powershell
.\target\release\nine-agent.exe doctor
```

NINE-Core (`http://127.0.0.1:9191`) の接続状態、GPU VRAM/温度、Chrome/Edge CDP バイナリ、Git、SQLite DB、登録済み 35 ツールを確認できます。

### 3. Desktop Web IDE ＋ スマホアクセスサーバーを同時起動（推奨）

`NINE-Agent-Mobile.bat`（または `NINE-Agent-Web.bat`）をダブルクリック、あるいは PowerShell から実行:

```powershell
.\scripts\launch_mobile.ps1 -Workspace "C:\path\to\your\project" -Mode auto-edit
```

- NINE-Core が未起動であれば自動的に起動します（すでに別モデルや `LONG_CONTEXT` 等で稼働中の NINE-Core は維持されます）。
- PC 用 Web IDE（`http://127.0.0.1:9195`）と、スマホ用 LAN サーバー（`http://<LAN-IP>:9196/m?token=...`）が同一ランタイムで同時起動します。
- PC 画面右上の **「📱 スマホ接続」** ボタンを押して QR コードをスマホカメラで読み取ると、トークン入力なしで即座にモバイル UI が開きます。
- 同じ Wi-Fi 内のスマホから到達できない場合は、管理者 PowerShell で 1 回だけ受信許可ルールを追加してください:
  ```powershell
  New-NetFirewallRule -DisplayName "NINE-Agent Mobile" -Direction Inbound -Protocol TCP -LocalPort 9196 -Profile Private -Action Allow
  ```

単体でスマホ専用サーバーのみ起動する場合:

```powershell
.\target\release\nine-agent.exe --workspace . mobile --port 9196
```

エージェントのみ停止する場合（NINE-Core は停止しません）:

```powershell
.\scripts\stop_agents.ps1
```

### 4. Ratatui TUI を起動

```powershell
.\target\release\nine-agent.exe --workspace . tui
```

- `Enter`: 送信、`Shift+Enter` / `Ctrl+J`: 改行
- `F2`: 右側 NINE-Core ステータス / チェックポイント / ツール一覧サイドバー切替
- `PgUp` / `PgDn`: 会話ログスクロール
- 承認待ちプロンプト時: `y` (1回許可) / `a` (このセッション中このツールを常に許可) / `n` (拒否)
- `Ctrl+C`: 終了

### 5. ヘッドレス CLI 実行 (`exec`)

```powershell
# 自動承認モードでタスクを実行
.\target\release\nine-agent.exe --workspace . --mode full-auto exec "Cargo.tomlとソース構成を調査して要約し、重要な設計方針を記憶に保存して"

# NDJSON ストリーム出力 (CI・自動化スクリプト向け)
.\target\release\nine-agent.exe --mode full-auto exec "git statusを確認" --json
```

---

## スラッシュコマンド（TUI / Web 共通）

| コマンド | 説明 |
|---|---|
| `/help` | コマンド一覧表示 |
| `/mode <suggest\|auto-edit\|full-auto>` | 承認ポリシーの切替 |
| `/profile <BALANCED\|FAST_DECODE\|LONG_CONTEXT\|...>` | NINE-Core 推論プロファイルを即時切替 |
| `/undo` | 直前のファイル書き込み・編集・パッチをロールバック |
| `/diff` | 現在の `git diff` を表示 |
| `/compact` | 会話履歴を要約圧縮してコンテキストを節約 |
| `/memory [検索語]` | 永続記憶の一覧または検索 |
| `/sessions` | 保存済みセッション一覧 |
| `/resume <session_id>` | 過去のセッションを復元して続行 |
| `/tools` | 登録済み 35 ツールの一覧 |
| `/clear` | 新しいセッションを開始 |

---

## 安全設計と承認ポリシー

3段階の承認モード（Codex 準拠）を備えています:

- `suggest`: 読み取り専用ツール（`read_file`, `grep_search`, `pc_list_windows`, `memory_search` 等）のみ自動実行。ファイル編集・シェル・PC操作・ブラウザ操作は毎回承認を要求。
- `auto-edit`（デフォルト）: 読み取り＋ワークスペース内ファイル編集（自動 Undo チェックポイント付き）を自動実行。シェル実行・PC-Use 操作・ブラウザ操作・NINE-Core プロファイル切替は承認を要求。
- `full-auto`: 全ツールを自動実行（ワークスペース外書き込み禁止および破壊的シェルコマンド拒否ガードレールは常に有効）。

また、すべての通信はローカルループバック (`127.0.0.1`) に限定され、ブラウザ自動化は必ず一時ディレクトリ (`%TEMP%\nine_agent_cdp_*`) の隔離プロファイルを使用し、ユーザーの通常 Chrome/Edge プロファイルには一切アクセスしません。

---

## 外部 OpenAI 互換 API への接続

デフォルトはローカルの Project NINE-Core (`http://127.0.0.1:9191/v1`) ですが、任意の OpenAI 互換サーバーにも接続可能です:

```powershell
.\target\release\nine-agent.exe --api-base http://127.0.0.1:1234/v1 --model your-model tui
```
