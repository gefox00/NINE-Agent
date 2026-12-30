# Sept 進捗報告（ナイン宛）— 2026-12-28

> 作成: Sept（セプト）／実測ベース。コミット／プッシュ／SD.Next モデル切替は未実施。
> 参照: `docs/sept_remaining_milestones_20261228_v5.md`（計画の正）

## 1. 実測スナップショット（2026-12-28、今回の計測）

| 項目 | 実測値 |
|---|---|
| ブランチ | `feat/organic-modeling-backends`（`origin` に対して **ahead 3**） |
| HEAD | `05e3a5b` fix(agent-core): raise default max_steps 20->60 and mark step-limit exhaustion as IncompleteResponse |
| 未コミット | **46 エントリ**（変更 17 ＋ 未追跡 29） |
| 変更差分 | **811 insertions / 318 deletions**（17 ファイル） |
| 実行中 nine-agent | PID 8936（17:41:23 起動） |
| NINE-Core | `http://127.0.0.1:9191/health` → **HTTP 200** |
| SD.Next | `http://127.0.0.1:7860/sdapi/v1/options` → **到達不可（未起動）** |

## 2. 完了済み

- **M6-1 Watchdog ライブ E2E**: 完了（2026-12-28 21:50、PID 50664、session `sess_33237fcd52`、exit 0・`turn_completed`）
- **VLM 評価復旧**: 完了（`376c9cd`、R0.4/R0.5 で `evaluated: true`）
- **狐ベンチ M0〜M4**: 完了、mesh-qa M5-1 完了
- **Jane**: `crates/nine-agent-core/src/jane.rs`（27,336 バイト、`pub mod jane` 宣言済み）。`#[test]` は今回の計測で **11 件**（v5 の「17 件」との差異あり — 計測方法の違いの可能性。コミット前に再確認推奨）
- **mesh-qa 任意ディレクトリ対応**: 実質完了。未追跡ファイルは計測で 5 件（`examples/example.md`、`knowledge/notes.md`、`references/notes.md`、`scripts/render_glb_workbench.py`、`tests/README.md`）＋ `skills/quadruped-morphology-analysis/`（SKILL.md＋スクリプト 2 件、合計 24,120 バイト）

## 3. 未実施・承認待ち

| ID | 作業 | 状態 |
|---|---|---|
| **M6-2** | 未コミット棚卸し・コミット | **承認待ち**（46 エントリの分類表作成が次の一手） |
| **M6-3** | 狐 M4 以降仕上げ | 未着手 |
| **M6-4** | mesh-qa 任意ディレクトリ対応 | 実質完了（コミット待ち） |
| **M7-1** | R0.6 SD1.5 欠落解消 | 未着手（SD.Next 未起動。R0.5 は全滅: VLM 1-2/10、背筋黒線なし・脚細長・マズル細長・赤み強い） |
| **M7-2** | 写真リアル系モデル承認取得 | 未着手（`flux_dev` 対象外、VRAM 8GB 制約下で代替モデルを承認取得） |
| **M7-3** | 合格画像の 3D 参照化 | 未着手（M7-1 完了後） |
| **M8-1** | Jane 統合 E2E | 未着手（M6-2 完了後） |

## 4. 禁止・承認制（変更なし）

- `flux_dev` はロード不能のため**使用禁止**。SD.Next のモデル切替は**承認制**（勝手に `sd_model_checkpoint` を変更しない）。
- コミット／プッシュは**承認待ち**。

## 5. 推奨実行順

1. **M6-2**（棚卸し分類表を作成 → 承認 → コミット）
2. **M7-1**（R0.6）— SD.Next 起動が前提
3. M6-3 → M7-2 → M7-3 → M8-1 の順

## 6. 添付 bundle

`SEPT_REPORT_20261228.zip` に本レポートと v5 マイルストーン文書を含みます。
