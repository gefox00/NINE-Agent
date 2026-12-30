# 残り作業マイルストーン統合版 v5（2026-12-28）

> 作成: Sept（セプト）／実測ベース。v4（`docs/sept_remaining_milestones_20261228_v4.md`）の更新版。
> 本ドキュメントは計画のみで、コミット／プッシュ／モデル切替は未実施。

## 1. 実測スナップショット（2026-12-28 17:41 頃）

| 項目 | 実測値 |
|---|---|
| ブランチ | `feat/organic-modeling-backends`（`origin` に対して **ahead 3**） |
| HEAD | `05e3a5b` fix(agent-core): raise default max_steps 20->60 and mark step-limit exhaustion as IncompleteResponse |
| 未コミット | **46 エントリ**（変更 17 ＋ 未追跡 29） |
| 実行中 nine-agent | PID 8936（17:41:23 起動） |
| NINE-Core | `http://127.0.0.1:9191/health` → **HTTP 200** |
| SD.Next | `http://127.0.0.1:7860/sdapi/v1/options` → **到達不可（未起動）** |
| Watchdog スクリプト | `scripts/sept_watchdog.ps1` / `scripts/run_verify_watchdog.ps1` 存在確認済み（ライブ E2E 実施済み：2026-12-28 21:50、exit 0・`turn_completed`） |

### 既存資産（未コミットだが整備済み）

- **Jane**: `crates/nine-agent-core/src/jane.rs`（`pub mod jane` 宣言済み、テスト 17 件）
- **mesh-qa**: 任意ディレクトリ対応 7 ファイル整備済み（`skills/mesh-qa/` 配下の examples/knowledge/references/scripts/tests）
- **VLM 評価**: 復旧済み（`376c9cd`、R0.4/R0.5 で `evaluated: true`）
- **狐ベンチ**: M0〜M4 完了、mesh-qa M5-1 完了
- **SD.Next**: アクティブ `stable-diffusion-v1-5`、R0.5 全滅（VLM 1-2/10、背筋黒線なし・脚細長・マズル細長・赤み強い）

### 禁止・承認制（変更なし）

- `flux_dev` はロード不能のため**使用禁止**。SD.Next のモデル切替は**承認制**（勝手に `sd_model_checkpoint` を変更しない）。
- コミット／プッシュは**承認待ち**。

## 2. マイルストーン

| ID | 作業 | 前提・完了条件 | 状態 |
|---|---|---|---|
| **M6-1** | Watchdog ライブ E2E（9197 検証インスタンス） | `run_verify_watchdog.ps1` でリリースビルド→9197 起動→ヘルスゲート→セッション作成→初期プロンプト→watchdog 実行。exit 0 を確認 | **完了**（2026-12-28 21:50、PID 50664、session `sess_33237fcd52`、exit 0・`turn_completed`） |
| **M6-2** | 未コミット棚卸し・コミット | 46 エントリを分類（Jane / mesh-qa / 狐 / Web / その他）し、承認後にコミット | 承認待ち |
| **M6-3** | 狐 M4 以降仕上げ | M4 完了後の仕上げ工程（mesh-qa M5-1 完了済み） | 未着手 |
| **M6-4** | mesh-qa 任意ディレクトリ対応 | 7 ファイル整備済み | 実質完了（コミット待ち） |
| **M7-1** | R0.6 SD1.5 欠落解消 | SD.Next 起動後、承認済みモデルで生成し VLM 7 点以上を達成 | 未着手（SD.Next 未起動） |
| **M7-2** | 写真リアル系モデル承認取得 | `flux_dev` 対象外。VRAM 8GB 制約下で代替モデルを承認取得 | 未着手 |
| **M7-3** | 合格画像の 3D 参照化 | M7-1 完了後、合格画像を 3D 参照として取り込む | 未着手 |
| **M8-1** | Jane 統合 E2E | M6-2 完了後、Jane を統合した E2E を実施 | 未着手 |

## 3. 推奨実行順

1. **M6-1**（Watchdog ライブ E2E）— **完了**（2026-12-28 21:50、exit 0）。
2. **M6-2**（棚卸し・コミット）— 承認後に一括整理。
3. **M7-1**（R0.6）— SD.Next 起動が前提。
4. M6-3 → M7-2 → M7-3 → M8-1 の順。

## 4. 未実施事項の明示

- コミット／プッシュ: **未実施**
- SD.Next モデル切替: **未実施**（承認制）
- Watchdog ライブ E2E: **完了**（2026-12-28 21:50、exit 0・`turn_completed`）
- R0.6 生成: **未実施**
