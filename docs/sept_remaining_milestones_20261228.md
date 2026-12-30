# SEPT 残作業マイルストーン（2026-12-28 更新）

## 現状（実測 2026-12-28）
- `git log --oneline -3`: `05e3a5b`（max_steps 20→60・上限降格 IncompleteResponse）、`376c9cd`（vision）、`f26758d`（CLI reasoning_effort）。コミット／プッシュは承認制で未実施。
- `git diff --stat`: 変更済み 17 ファイル、+811 / −318 行。`git status --short`: 43 行（未追跡含む）。
- 狐ベンチ M0〜M4 完了。`mesh-qa` M5-1 完了（`docs/sept_roadmap_20261228.md`）。
- Watchdog: `.nine-agent/SEPT_WATCHDOG_001_FINAL/` 存在。DryRun PASS（exit 0、resume 1回、`turn_completed` 到達）。ライブ 9197 E2E 未実施。
- ターン終了条件: `.nine-agent/bundle_turn_end_conditions_20261228/` 存在。`TurnState` 判定・`turn_runs` 永続化を確認済み。

## マイルストーン
| ID | 内容 | 状態 | 完了条件 |
|---|---|---|---|
| M6-1 | Watchdog ライブ E2E（9197 実サーバー） | 未実施 | キャンセル→Resume→`turn_completed` を実測し、重複 Resume 抑止ガードの要否を記録 |
| M6-2 | 未コミット変更の棚卸し・コミット | 承認待ち | ナインの明示承認後にのみコミット／プッシュ |
| M6-3 | 狐モデル M4 以降の仕上げ（色グラデーション等） | 指示待ち | CYCLES_CPU 正面 270° レンダで VLM 実評価記録（未ロード時は `evaluated: false` と正直に報告） |
| M6-4 | mesh-qa 任意推奨ディレクトリ整備 | 未着手 | 警告のみ。必要時に追加 |

## 制約
- コミット／プッシュ／本番変更は承認制。実行中のエージェント自身からは再起動しない。
- SD.Next `flux_dev` 使用禁止・モデル切替承認制。GPL-3.0 コード取り込み禁止。
- `session_id` は属性のみ。実行結合は `TurnRequest.session_id` の明示伝播のみ。
