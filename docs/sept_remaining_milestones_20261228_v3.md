# SEPT 残作業マイルストーン（統合版 v3・2026-12-28）

> v2（`docs/sept_remaining_milestones_20261228_v2.md`）の実測更新版。実測値と推定を区別する。コミット／プッシュ未実施（承認制）。

## 現状（実測・2026-12-28）

### Git
- HEAD: `05e3a5b`（`feat/organic-modeling-backends`、origin より ahead 3）。
- 未コミット: 変更済み 17 件＋未追跡 27 件（計 44 エントリ）。`git diff --stat`: 811 insertions / 318 deletions。
- 主な未追跡: `crates/nine-agent-core/src/jane.rs`（Jane 提案ワークフロー、17 テスト通過）、`docs/sept_fox_*`、`docs/sept_roadmap_20261228.md`、`scripts/*`（watchdog・gray-fox 生成・gltf/trimesh）、`skills/mesh-qa/{examples,knowledge,references,scripts,tests}/`。

### Jane（新規・未コミット）
- `crates/nine-agent-core/src/jane.rs`（`lib.rs:15,17` で公開）。`Proposal`（approve / to_markdown / from_markdown）と `Jane`（write_proposal / worktree_dir / remove_worktree）。テスト 17 件通過（実測）。

### mesh-qa（任意ディレクトリ整備済み・未コミット）
- 7 ファイル: `manifest.json`、`SKILL.md`、`examples/example.md`、`knowledge/notes.md`、`references/notes.md`、`scripts/render_glb_workbench.py`、`tests/README.md`。v2 の M6-4 は実質完了（コミット待ちのみ）。

### VLM 評価（復旧済み）
- 原因: 実行中プロセスがパッチ前バイナリだったこと。`enable_thinking: false` 付与＋参照画像2枚添付＋エラー診断改善を `376c9cd` にコミット済み。R0.4・R0.5 で VLM 実評価できた（`evaluated: true`）。

### 画像生成（SD.Next）
- アクティブモデル: `stable-diffusion-v1-5`（512px）。`flux_dev` 使用禁止・モデル切替承認制（ナイン指示 2026-07-12）。
- R0.5（seed41-43）全滅: VLM 1/10〜2/10。共通欠落: 背筋黒線なし／脚が細長すぎ／マズルが細長い／赤みが強い。側面構図でも再現 → モデル側バイアスと判定。R0.4（Illustrious SDXL）も同種欠落。

### 狐ベンチ / Watchdog / ターン終了条件
- 狐ベンチ M0〜M4 完了、`mesh-qa` M5-1 完了（`docs/sept_roadmap_20261228.md`）。
- Watchdog: `.nine-agent/SEPT_WATCHDOG_001_FINAL/`、DryRun PASS（exit 0、resume 1回、`turn_completed` 到達）。ライブ 9197 E2E 未実施。
- ターン終了条件: `.nine-agent/bundle_turn_end_conditions_20261228/REPORT.md`、TurnState 判定・`turn_runs` 永続化確認済み。

## マイルストーン

| ID | 内容 | 状態 | 完了条件 |
|---|---|---|---|
| M6-1 | Watchdog ライブ E2E（9197 実サーバー） | 未実施 | キャンセル→Resume→`turn_completed` を実測し、重複 Resume 抑止ガードの要否を記録 |
| M6-2 | 未コミット変更の棚卸し・コミット | 承認待ち | ナインの明示承認後にのみコミット／プッシュ。Jane・mesh-qa・web/CLI 変更を論理単位で分割 |
| M6-3 | 狐モデル M4 以降の仕上げ（色グラデーション等） | 指示待ち | CYCLES_CPU 正面 270° レンダで VLM 実評価記録（未ロード時は `evaluated: false` と正直に報告） |
| M6-4 | mesh-qa 任意推奨ディレクトリ整備 | 実質完了（未コミット） | M6-2 でコミットすれば完了 |
| M7-1 | 画像生成 R0.6: SD1.5 での欠落解消 | 未着手 | 背筋黒線・短脚・短吻・白い尻尾先端を VLM 10点満点中 7点以上で1枚以上。構図固定＋ネガティブ強化＋seed スイープ（承認済みモデル内のみ） |
| M7-2 | 画像生成 R0.7: 写真リアル系モデルの承認取得 | 承認待ち | VRAM 8GB で動く写真リアル系チェックポイントの切替承認（`flux_dev` は対象外）。承認なしに切替しない |
| M7-3 | 画像生成 R0.8: 合格画像の 3D 参照化 | M7-1 完了後 | 合格画像を `blender_red_fox_modeling` / 狐ベンチの参照として取り込み、正面 270° レンダで再評価 |
| M8-1 | Jane 提案ワークフローの統合 | 未着手 | `jane.rs` をコミット後、提案→承認→worktree の E2E を実測し、承認制フローとの整合を記録 |

## 制約
- コミット／プッシュ／本番変更は承認制。実行中のエージェント自身からは再起動しない。
- SD.Next `flux_dev` 使用禁止・モデル切替承認制。GPL-3.0 コード取り込み禁止。
- `session_id` は属性のみ。実行結合は `TurnRequest.session_id` の明示伝播のみ。
- 画像生成の評価は VLM 実測のみ。未ロード時は `evaluated: false` と報告し、推測で合格にしない。
