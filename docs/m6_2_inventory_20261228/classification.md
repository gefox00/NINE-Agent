# M6-2 棚卸し分類表（全パス）

**基準**: 2026-12-28 22:12:31 +09:00 ／ ブランチ `feat/organic-modeling-backends` ／ HEAD `05e3a5b` ／ upstream `origin/feat/organic-modeling-backends` ／ ahead 3 ／ ステージ済み 0 ／ 未ステージ変更 17 ／ 未追跡（集約表示）32 ／ 未追跡（展開）34 ／ 合計（集約）49 ／ 合計（展開）51

> 報告時の基準（変更17＋未追跡29＝46）との差異: 未追跡は集約表示で 32 件（展開 34 件）。差は今回の実測が正。`SEPT_REPORT_20261228.zip`（本セッションで作成）を含むため。ステージ済みと未ステージの両方に変更があるパスは存在しない（ステージ済み 0 件）。

## 分類表

| 相対パス | Git 状態 | 変更の目的 | 分割案と依存先 | 判断の根拠・不足する試験 |
|---|---|---|---|---|
| `Cargo.lock` | 未ステージ変更（+2） | `chrono` / `tokio-util` 依存追加のロック更新 | C1（Jane/CLI）と同時 | `crates/nine-cli/Cargo.toml` と連動。単独採用不可 |
| `crates/nine-agent-core/src/lib.rs` | 未ステージ変更 | `pub mod jane` 宣言、`pub use jane::{Jane, Proposal}`、`AgentProfile` 再エクスポート | C1 | `jane.rs` なしではコンパイル不可。単独採用不可 |
| `crates/nine-agent-core/src/sept.rs` | 未ステージ変更 | `AgentProfile`（sept/jane プロファイル）追加、`SeptProfile::default_profile()`、`SeptPreferences` に `PartialEq, Eq` | C1 | `lib.rs` の再エクスポートと連動。`jane.rs` の `Proposal` とは独立だが同一コミット推奨 |
| `crates/nine-agent-core/src/jane.rs` | 未追跡（27,336 B） | Jane 実装（`Proposal` / `Jane`、テスト 17 件） | C1 | `lib.rs` と同時必須。テスト実行ログは未取得（保留） |
| `crates/nine-cli/Cargo.toml` | 未ステージ変更 | `chrono` / `tokio-util` 依存追加 | C1 | `main.rs` の Jane CLI と連動 |
| `crates/nine-cli/src/main.rs` | 未ステージ変更（+138） | `jane` サブコマンド（list/show/approve/patch、パス検証 `resolve_proposal_path`） | C1 | `jane.rs` の `Proposal` API に依存。単独採用不可 |
| `crates/nine-core-client/src/lib.rs` | 未ステージ変更（+22） | `CoreAuxCapabilities` に `llm_state` / `llm_model` / `llm_profile` / `llm_ctx` / `llm_reasoning_effort` を追加 | C2（独立） | 既存コードへの追加のみ。C1 とは独立。最小試験: `cargo test -p nine-core-client` |
| `crates/nine-web/src/lib.rs` | 未ステージ変更（+30） | `POST /api/files/open`（`explorer.exe` 起動） | C3（Web） | `app.js` のファイル操作 UI と連動。単独採用は可能だが UI なしでは未使用 |
| `crates/nine-web/assets/app.js` | 未ステージ変更（+117） | セッション再開 UI（`resumeSession`、完了アクション表示） | C3 | `nine-web/src/lib.rs` の resume エンドポイント前提。単独採用不可 |
| `crates/nine-web/assets/index.html` | 未ステージ変更（+20） | 上記 UI の DOM 追加 | C3 | `app.js` と連動 |
| `crates/nine-web/assets/styles.css` | 未ステージ変更（+4） | 完了アクション用スタイル | C3 | `app.js` と連動 |
| `crates/nine-web/assets/mobile.css` | 未ステージ変更（+10） | モバイル UI 調整 | C4（Mobile） | `mobile.html` / `mobile.js` と連動 |
| `crates/nine-web/assets/mobile.html` | 未ステージ変更（579 行、再整形主体） | モバイル UI 再整形＋タブ切替 | C4 | 差分が大きいため要レビュー。`mobile.js` と連動 |
| `crates/nine-web/assets/mobile.js` | 未ステージ変更（+22） | タブ切替（memory/rag/hive/engine） | C4 | `mobile.html` と連動 |
| `skills/mesh-qa/SKILL.md` | 未ステージ変更（+2） | 任意ディレクトリ対応の記述 | C5（mesh-qa） | 未追跡 5 ファイルと同時 |
| `skills/mesh-qa/manifest.json` | 未ステージ変更（+52） | 依存パスを `skills/mesh-qa/scripts/render_glb_workbench.py` に明示 | C5 | 未追跡スクリプトと同時必須 |
| `skills/mesh-qa/examples/example.md` | 未追跡（603 B） | mesh-qa 例 | C5 | — |
| `skills/mesh-qa/knowledge/notes.md` | 未追跡（360 B） | mesh-qa 知識メモ | C5 | — |
| `skills/mesh-qa/references/notes.md` | 未追跡（614 B） | mesh-qa 参照メモ | C5 | — |
| `skills/mesh-qa/scripts/render_glb_workbench.py` | 未追跡（4,332 B） | Workbench 5 角度レンダリング | C5 | `manifest.json` の依存先。必須 |
| `skills/mesh-qa/tests/README.md` | 未追跡（458 B） | mesh-qa テスト説明 | C5 | — |
| `skills/quadruped-morphology-analysis/SKILL.md` | 未追跡（1,667 B） | 四足動物形態分析スキル | C6（別スキル） | mesh-qa とは別集計 |
| `skills/quadruped-morphology-analysis/scripts/analyze_quadruped.py` | 未追跡（5,075 B） | 形態分析スクリプト | C6 | `SKILL.md` と同時 |
| `skills/quadruped-morphology-analysis/scripts/validate_morphology.py` | 未追跡（991 B） | 形態検証スクリプト | C6 | `analyze_quadruped.py` と同時推奨 |
| `skills/quadruped-morphology-analysis/scripts/__pycache__/*.pyc` | 未追跡（2 件） | Python バイトコード生成物 | **除外**（`.gitignore` 候補） | 生成物。採用しない |
| `skills/procedural-character-modeling/presets/summer_red.json` | 未ステージ変更（+53） | JSON 再整形のみ（値の変更なし） | C7（狐制作） | `generate_fox.py` と同時推奨。単独でも無害 |
| `skills/procedural-character-modeling/scripts/generate_fox.py` | 未ステージ変更（+12） | 耳高さ `0.138→0.155` 等の微調整 | C7 | `summer_red.json` と同時推奨 |
| `docs/sept_fox_completion_spec.md` | 未追跡（4,578 B） | 狐完成仕様 | C8（文書） | — |
| `docs/sept_fox_roadmap.md` | 未追跡（2,847 B） | 狐ロードマップ | C8 | — |
| `docs/sept_remaining_milestones_20261228.md` | 未追跡（1,893 B） | マイルストーン v1 | C8 | 履歴。v5 が正 |
| `docs/sept_remaining_milestones_20261228_v2.md` | 未追跡（4,199 B） | マイルストーン v2 | C8 | 履歴 |
| `docs/sept_remaining_milestones_20261228_v3.md` | 未追跡（4,706 B） | マイルストーン v3 | C8 | 履歴 |
| `docs/sept_remaining_milestones_20261228_v4.md` | 未追跡（2,711 B） | マイルストーン v4 | C8 | 履歴 |
| `docs/sept_remaining_milestones_20261228_v5.md` | 未追跡（3,837 B） | マイルストーン v5（計画の正） | C8 | — |
| `docs/sept_report_20261228.md` | 未追跡（3,182 B） | ナイン宛進捗報告 | C8 | — |
| `docs/sept_roadmap_20261228.md` | 未追跡（1,850 B） | ロードマップ | C8 | — |
| `scripts/build_gray_fox_prompts.py` | 未追跡（2,096 B） | 狐プロンプト生成 | C9（狐生成スクリプト） | SD.Next 依存。実行は承認制 |
| `scripts/gen_gray_fox.py` | 未追跡（1,933 B） | 狐生成 | C9 | 同上 |
| `scripts/gen_gray_fox_R0.3.py` | 未追跡（1,481 B） | 狐生成 R0.3 | C9 | 同上 |
| `scripts/gen_gray_fox_sd15.py` | 未追跡（1,843 B） | 狐生成 SD1.5 | C9 | 同上 |
| `scripts/gen_gray_fox_v2.py` | 未追跡（1,568 B） | 狐生成 v2 | C9 | 同上 |
| `scripts/gltf_stl_tools.py` | 未追跡（8,465 B） | GLTF/STL 変換ツール | C10（ツール） | 独立。最小試験: 既存 GLB での実行確認 |
| `scripts/trimesh_inspect.py` | 未追跡（4,673 B） | trimesh 検査 | C10 | 独立 |
| `scripts/sept_watchdog.ps1` | 未追跡（12,966 B） | Watchdog 本体（9197） | C11（Watchdog） | `run_verify_watchdog.ps1` と同時 |
| `scripts/run_verify_watchdog.ps1` | 未追跡（8,137 B） | Watchdog 検証ランナー | C11 | `sept_watchdog.ps1` と同時 |
| `scripts/restart_nine_agent.ps1` | 未追跡（4,973 B） | nine-agent 再起動 | C11 | 独立だが Watchdog と同系統 |
| `scripts/verify_interactive.ps1` | 未追跡（7,170 B） | 対話検証 | C11 | 独立 |
| `CORE_MAINT_BASELINE_01.zip` | 未追跡（10,861 B） | 過去の ZIP | **保管候補** | 採用しない |
| `NINE_ARCHITECTURE_AUDIT_BUNDLE_01.zip` | 未追跡（18,777,924 B） | 過去の ZIP（大型） | **保管候補** | 採用しない |
| `SEPT_REPORT_20261228.zip` | 未追跡（4,195 B） | 本セッションで作成した bundle | **除外**（今回作成分） | 棚卸し件数から分離 |
| `SEPT_REPORT_WEB_PANE_20261227.zip` | 未追跡（53,233 B） | 過去の ZIP | **保管候補** | 採用しない |
| `SEPT_WATCHDOG_001_FINAL.zip` | 未追跡（14,586 B） | 過去の ZIP | **保管候補** | 採用しない |

## 分割順と依存関係

| 順 | 分割案 | 内容 | 依存先 | 最小テスト | 単独採用で壊れる組み合わせ |
|---|---|---|---|---|---|
| 1 | **C1 Jane** | `jane.rs` + `lib.rs` + `sept.rs` + CLI（`Cargo.toml`/`main.rs`）+ `Cargo.lock` | なし | `cargo test -p nine-agent-core jane`、`cargo test -p nine-cli` | `lib.rs` だけ／`main.rs` だけ → コンパイル不可 |
| 2 | **C2 CoreClient** | `nine-core-client/src/lib.rs` | なし | `cargo test -p nine-core-client` | なし（追加のみ） |
| 3 | **C3 Web** | `nine-web/src/lib.rs` + `app.js`/`index.html`/`styles.css` | なし | `cargo test -p nine-web`、手動で再開 UI 確認 | `app.js` だけ → resume エンドポイント未実装 |
| 4 | **C4 Mobile** | `mobile.css`/`mobile.html`/`mobile.js` | なし | 手動でモバイル UI 確認 | `mobile.js` だけ → タブ DOM 未整備 |
| 5 | **C5 mesh-qa** | `SKILL.md`/`manifest.json` + 未追跡 5 ファイル | なし | `skill_validate mesh-qa`、Workbench レンダリング 1 回 | `manifest.json` だけ → 依存スクリプト不在 |
| 6 | **C6 四足形態分析** | `quadruped-morphology-analysis/`（`.pyc` 除外） | なし | `skill_validate quadruped-morphology-analysis` | `SKILL.md` だけ → スクリプト不在 |
| 7 | **C7 狐制作** | `summer_red.json` + `generate_fox.py` | なし | Blender で 1 回生成 | なし（微調整のみ） |
| 8 | **C8 文書** | `docs/` 未追跡 10 ファイル | なし | なし（読み物） | なし |
| 9 | **C9 狐生成スクリプト** | `gen_gray_fox*.py` + `build_gray_fox_prompts.py` | SD.Next 起動（実行時） | SD.Next 到達確認後、1 回生成 | なし（実行は承認制） |
| 10 | **C10 ツール** | `gltf_stl_tools.py` + `trimesh_inspect.py` | なし | 既存 GLB で 1 回実行 | なし |
| 11 | **C11 Watchdog** | `sept_watchdog.ps1` + `run_verify_watchdog.ps1` + `restart_nine_agent.ps1` + `verify_interactive.ps1` | なし | `run_verify_watchdog.ps1`（再試験は不要と指示あり） | `run_verify_watchdog.ps1` だけ → 本体不在 |

## 既にコミット済みの先行分（別表）

| コミット | 内容 |
|---|---|
| `05e3a5b` | fix(agent-core): raise default max_steps 20->60 and mark step-limit exhaustion as IncompleteResponse |
| `376c9cd` | fix(vision): disable thinking for VLM eval, attach reference image, improve error diagnostics |
| `f26758d` | fix(cli): accept NINE-Core reasoning_effort aliases default/none/off |

## 保留・除外

- `__pycache__/*.pyc`（2 件）: 生成物。採用しない。
- `*.zip`（5 件）: 保管候補。`SEPT_REPORT_20261228.zip` は今回作成分として棚卸し件数から分離。
- `scripts/gen_gray_fox*.py` の実行: SD.Next 未起動のため保留。モデル切替は承認制。
