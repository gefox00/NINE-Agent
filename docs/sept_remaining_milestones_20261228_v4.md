# 残り作業マイルストーン統合版 v4（2026-12-28）

## 実測スナップショット（2026-12-28 計測）

- HEAD: `05e3a5b`（`fix(agent-core): raise default max_steps 20->60`、直下 `376c9cd` VLM 修正、`f26758d` reasoning_effort エイリアス）。ahead 3（origin/main 比較は未確認）。
- 未コミット: 45 エントリ（変更 17 ファイル、811+/318-、未追跡 28）。
- Jane: `crates/nine-agent-core/src/jane.rs`（`pub mod jane` / `pub use jane::{Jane, Proposal}` 宣言済み、テスト 17 件）。未コミット。
- mesh-qa: 任意ディレクトリ対応 7 ファイル整備済み（SKILL.md / manifest.json / examples / knowledge / references / scripts / tests）。未コミット。
- VLM 評価: 復旧済み（`376c9cd`、R0.4/R0.5 で `evaluated: true`）。
- SD.Next: **現在到達不可**（`127.0.0.1:7860` 接続失敗）。アクティブモデルは `stable-diffusion-v1-5`（512px）。R0.5 は全滅（VLM 1-2/10、背筋黒線なし・脚細長・マズル細長・赤み強い）。
- 禁止事項: `flux_dev` 使用禁止・モデル切替は承認制。コミット/プッシュは未実施。

## マイルストーン

| ID | 作業 | 完了条件 | 依存 |
|---|---|---|---|
| M6-1 | Watchdog ライブ E2E（9197） | `scripts/run_verify_watchdog.ps1` が実プロセスで通過 | なし |
| M6-2 | 未コミット棚卸し・コミット | 45 エントリを分類し、承認後にコミット（プッシュは別承認） | 承認待ち |
| M6-3 | 狐 M4 以降仕上げ | M4 仕上げ → M5-2 以降の mesh-qa 検証 | M6-2 推奨 |
| M6-4 | mesh-qa 任意ディレクトリ対応 | 7 ファイル整備済み（実質完了、コミット待ち） | M6-2 |
| M7-1 | R0.6 SD1.5 欠落解消 | 側面構図・短脚・短吻・背筋黒線をプロンプトで補い VLM 7 点以上 | SD.Next 起動 |
| M7-2 | 写真リアル系モデル承認取得 | `flux_dev` 対象外。VRAM 8GB 制約下で SD1.5 以外の承認済みモデルを確定 | ナイン承認 |
| M7-3 | 合格画像の 3D 参照化 | M7-1 合格画像を Blender 参照として取り込み | M7-1 |
| M8-1 | Jane 統合 E2E | Proposal → 承認 → worktree パッチ適用の実機検証 | M6-2 |

## 推奨順序

1. M6-1（Watchdog ライブ E2E）— 既存スクリプトで即検証可能。
2. M6-2（棚卸し・コミット）— 承認取得後に一括整理。
3. M7-1（R0.6）— SD.Next 起動後に生成・VLM 評価。
4. M8-1（Jane E2E）— M6-2 後に統合検証。

## 未実施事項

- コミット / プッシュ: 未実施（承認待ち）。
- SD.Next 起動確認: 現在到達不可。
- M6-1 ライブ E2E: 未実施。
