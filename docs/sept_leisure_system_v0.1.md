> **履歴資料**　現行の隔離実行手順と制約は [実行基盤の修正記録](sept_leisure_runtime_hardening.md) を参照。下記 v0.3 の中断同期は当時の設計意図で、v0.3.1 の実装は開始前の一回だけ確認していた。現在はホスト既定無効で、旧トークンとボーナス付与経路は廃止した。

# SEPT LEISURE SYSTEM v0.1 — 調査・設計・検証

## 1. 現行アーキテクチャ調査（実測）

- `ExecutionMode`（`crates/nine-protocol/src/lib.rs:125`）: 8種（auto/chat/coding/research/desktop/maker/maintenance/all_tools）。ツール選択のみで、活動モードではない。
- `HiveExecutionMode`（`crates/nine-agent-core/src/hive/`）: チーム編成用。余暇とは無関係。
- `AgentRuntime`（`crates/nine-agent-core/src/lib.rs`）: セッション明示・リソースロック・承認・`CheckpointStack`・`EventHub`。余暇をここに埋め込むと業務経路に影響するため**不採用**。
- `jane.rs`（696行）: 提案のみの自己改善（`Proposal`、承認記録付き）。R6 の既存経路として再利用。
- `nine-memory`（SQLite v4）: 業務記憶。余暇経験は分離すべき（R5）。
- **既存の破損**: 作業ツリーのルート `Cargo.toml` が `crates/nine-cli/Cargo.toml` の内容で上書きされており（`git diff` 22+/63-）、`cargo` はワークスペースとして認識できない。HEAD 版では正常。検証時は HEAD 版で実行し、作業ツリーは元の状態に戻した（`git status` で `M Cargo.toml` のまま）。**本番ビルド前に別途復旧が必要**（M6-2 棚卸し対象）。

## 2. 設計

独立モジュール `crates/nine-agent-core/src/leisure.rs`（`pub mod leisure` 宣言のみ追加）。`AgentRuntime`・`ExecutionMode`・HIVE には一切触れない。

- **R1**: `ActivityMode`（Work/Maintenance/AutonomousResearch/Leisure/Social/Idle）。業務は `preempt_for_work()` で即時中断（ポーリングなし）。
- **R2**: `LeisureState` キュー。登録・優先度・選択（最高優先度、未選択=Idle が正常）・中断/再開・完了/取り下げ。
- **R3**: `LeisureBudget`（時間/ステップ/トークン）。基本上限は `owner_set_base` のみ（エージェントの自己変更不可）。ボーナスは `evidence_id` 非空＋`independently_verified` 必須。枯渇時は `tick()` が中断＋Idle へ降格。
- **R4**: JSON 原子保存（`.tmp`→rename）`.nine-agent/leisure_state.json`。再起動後は `load()` で再開可能。チェックポイント/ウォッチドッグとは独立（余暇は副作用なしのため自動再実行しない方針と整合）。
- **R5**: `kind_counts` は観測のみ。選好の強制・推奨ロジックなし。業務記憶（SQLite）とは別ファイル。
- **R6**: `propose_improvement()` → `jane::Proposal`（提案のみ、承認制）。
- **R7**: `MgbaBackend` トレイトのみ。`MgbaUnavailable` は全メソッドで明示エラー。エミュレータ未起動。
- **安全**: 既定 `enabled: false`。無限ループ防止のためポーリングループは実装せず、呼び出し側が明示 `tick()` する設計。

## 3. 検証結果

```
cargo test -p nine-agent-core leisure   (HEAD 版 Cargo.toml で実行)
6 passed; 0 failed
- disabled_by_default_and_register_rejected
- select_pause_resume_complete_and_priority
- choosing_none_is_idle_and_work_preempts
- budget_exhaustion_degrades_to_idle_and_bonus_needs_evidence
- persistence_roundtrip_and_withdraw
- proposal_bridge_and_mgba_stub
rustfmt --check: OK
```

## 3.5 v0.2 追加（2026-12-29）

- **P2 `LeisureRunner`**：`Arc<AtomicBool>` 中断フラグ＋`Instant` デッドライン＋`max_steps` で、呼び出し側のステップクロージャ（既承認ツールのみ）を駆動。完了時は `complete`、中断/タイムアウト時は `pause`（完了扱いにしない）、`timings_present=false` は Idle 降格。予算枯渇・無効時は実行拒否。権限付与・作業キューへの干渉なし。ステップがフラグを無視する場合はデッドライン事後チェックで有界化（前提 A1: 呼び出し側ツールタイムアウト）。
- **P5 `Observation`**：観測記録のみ。評価指標化・強制活動・自己改善トリガには使わない。
- **復旧**：`LeisureState::load` で永続化された `Active` は `Paused`＋`Idle` に復旧（クラッシュ後の誤完了防止）。
- **検証**：`cargo test -p nine-agent-core leisure` → **9 passed**（v0.1 の 6 件＋runner 完了/中断、unmeasurable 降格、load 復旧の 3 件）。

## 3.6 v0.3 追加（2026-12-29）

- **`LeisureInferenceAdapter`**：`InferenceBackend` への推論専用アダプタ。`ToolDefinition` は空配列（ツール実行経路に一切到達しない）、`CancellationToken` は `LeisureRunner` の中断フラグと同期し、ステップ完了時に `TurnTimings` を返却。`run_leisure_async` が `tokio::select!` でデッドラインと中断を監視し、ステップ完了後に `timings_present` を検証する。
- **`AgentRuntime::run_leisure`**：薄い入口。`.nine-agent/leisure_state.json` を読み込み（`recover_after_restart` で Active→Paused）、アダプタで実行し、終了後に状態を保存する。セッション状態・`EventHub`・承認フローには触れない。既定無効のまま（有効化は呼び出し側が永続化状態で明示）。
- **検証**：`cargo test -p nine-agent-core leisure` → **9 passed**、`cargo clippy -p nine-agent-core --all-targets -- -D warnings` OK、`cargo fmt --all -- --check` OK。

## 4. 既知の制約

- 本番有効化（`enable()` の呼び出し経路・Web/TUI UI・スケジューラ連携）は未実装。承認待ち。
- 予算の実消費計測（実時間・実トークン）は呼び出し側の責務。現状は `tick()` 引数で渡す方式。
- ルート `Cargo.toml` の破損は本変更の範囲外（事前存在）。

## 5. mGBA 将来設計

`MgbaBackend` 実装時に: 起動は承認制・隔離ディレクトリ、フレーム観測は低頻度（例: 1fps サンプリング）、入力は allowlist、セーブステートは `.nine-agent/mgba/` 配下のみ、予算枯渇/業務割り込みで `pause()`→`stop()`。ROM の著作権・ライセンスは利用者が責任を持つ前提。

## 6. セプトの自己評価・改善提案

- 使いやすさ: 「選ばない」ことを正常扱い・業務即時中断・予算降格が、余暇を業務の邪魔にしない設計になっている。
- 改善提案（Jane 経由で承認制）: (1) 予算の実測計測を `TurnTimings` と接続、(2) 活動履歴の要約を週次で自己レビューに回す、(3) mGBA 実装前に「観測のみモード」の安全性検証。
- 本機能自体への懸念: 余暇予算の「効率化ボーナス」が業務品質低下を招く恐れがあるため、独立検証を必須とした。検証者（人間/別エージェント）がいない環境ではボーナスは事実上付与されない設計とする。
