# M6-2 照合結果（報告との食い違い）

## 1. Jane: `#[test]` 11 件 vs v5 の 17 件

**結論: 食い違いではない。属性の種類を分けて数えると一致する。**

実測（`crates/nine-agent-core/src/jane.rs`、未追跡ファイル）:

| 属性 | 件数 | 行 |
|---|---|---|
| `#[test]` | 11 | 404, 417, 428, 438, 444, 450, 579, 590, 597, 610, 658 |
| `#[tokio::test]` | 6 | 460, 475, 525, 619, 672, 686 |
| **合計** | **17** | `mod tests` は 399 行から |

- 数えた件数: **17**（`#[test]` 11 + `#[tokio::test]` 6）
- 実行した件数: **未確認**（今回 `cargo test` は未実行。指示により再試験は不要と判断）
- 合格件数: **未確認**
- v5 の「17 件」の根拠: 属性を区別しない総数として一致する。保留不要。

## 2. M6-4: mesh-qa 整備済み 7 ファイル vs 未追跡 5 ファイル

**結論: 7 ファイルは「追跡済み 2 + 未追跡 5」で一致する。差分 2 件は未ステージ変更。**

| パス | Git 状態 | サイズ |
|---|---|---|
| `skills/mesh-qa/SKILL.md` | 未ステージ変更 | 806 B |
| `skills/mesh-qa/manifest.json` | 未ステージ変更 | 1,268 B |
| `skills/mesh-qa/examples/example.md` | 未追跡 | 603 B |
| `skills/mesh-qa/knowledge/notes.md` | 未追跡 | 360 B |
| `skills/mesh-qa/references/notes.md` | 未追跡 | 614 B |
| `skills/mesh-qa/scripts/render_glb_workbench.py` | 未追跡 | 4,332 B |
| `skills/mesh-qa/tests/README.md` | 未追跡 | 458 B |

- `manifest.json` の差分は依存パス明示（`skills/mesh-qa/scripts/render_glb_workbench.py`）と整形が主体。
- `SKILL.md` の差分は 2 行のみ。
- `skills/quadruped-morphology-analysis/`（SKILL.md + スクリプト 2 件 + `__pycache__` 2 件）は別スキルとして別集計。mesh-qa の 7 ファイルには含めない。

## 3. M6-1: Watchdog ライブ E2E（`sess_33237fcd52`）

**結論: 正常完了のみの試験。キャンセル二重検出の解消は別判定（未確認）。**

根拠: `.nine-agent/watchdog-sess_33237fcd52.log`（実測）

- 開始: `[2026-12-28 21:50:18] SEPT-WATCHDOG-001 started (port=9197 session=sess_33237fcd52 maxResumes=2 maxMinutes=10 poll=5s stall=120s dryRun=False)`
- 終了イベント: `seq=151 type=turn_completed`（21:50:33）
- 終了理由: `turn_completed: task finished successfully.`
- 再開要求数: **0**（`resume` の記録なし）
- 再開後のターン数: **0**（再開なし）
- 停止理由: なし（正常完了）
- イベント総数: seq 1〜151、約 15 秒で完了
- 以前のキャンセル二重検出が解消したか: **別判定**。本ログにはキャンセルイベントがなく、確認できない。

## 4. SD.Next

| 項目 | 実測 |
|---|---|
| 到達可否 | **到達不可**（`http://127.0.0.1:7860/sdapi/v1/options` 接続失敗） |
| 起動状態 | 未起動（推定。プロセス確認は未実施） |
| 最後に確認したモデル | **未確認**（到達不可のため `sd_model_checkpoint` を取得できず） |

今回の棚卸しでは起動やモデル変更は行っていない。NINE-Core は `http://127.0.0.1:9191/health` で HTTP 200。
