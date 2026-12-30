# M6-2 棚卸し報告（ナイン宛）

**基準**: 2026-12-28 22:12:31 +09:00 ／ `feat/organic-modeling-backends` ／ HEAD `05e3a5b` ／ upstream `origin/feat/organic-modeling-backends` ／ ahead 3 ／ ステージ済み 0 ／ 未ステージ変更 17 ／ 未追跡（集約）32 ／ 合計（集約）49 ／ 合計（展開）51

> 報告時の基準（変更17＋未追跡29＝46）との差異: 未追跡は集約表示で 32 件（展開 34 件）。差は今回の実測が正。`SEPT_REPORT_20261228.zip`（本セッションで作成）を含むため。ステージ済みと未ステージの両方に変更があるパスは存在しない（ステージ済み 0 件）。

## 今すぐ採用を検討できる変更

| 分割案 | 内容 | 備考 |
|---|---|---|
| **C1 Jane** | `jane.rs` + `lib.rs` + `sept.rs` + CLI + `Cargo.lock` | 依存なし。最小試験: `cargo test -p nine-agent-core jane` |
| **C2 CoreClient** | `nine-core-client/src/lib.rs`（+22） | 追加のみ。独立 |
| **C3 Web** | `nine-web/src/lib.rs` + `app.js`/`index.html`/`styles.css` | resume UI 一式 |
| **C4 Mobile** | `mobile.css`/`mobile.html`/`mobile.js` | 差分が大きい（579 行）ため要レビュー |
| **C5 mesh-qa** | `SKILL.md`/`manifest.json` + 未追跡 5 ファイル | M6-4 実質完了 |
| **C6 四足形態分析** | `quadruped-morphology-analysis/`（`.pyc` 除外） | 別スキル |
| **C7 狐制作** | `summer_red.json` + `generate_fox.py` | 微調整のみ |
| **C8 文書** | `docs/` 未追跡 10 ファイル | 読み物 |
| **C10 ツール** | `gltf_stl_tools.py` + `trimesh_inspect.py` | 独立 |
| **C11 Watchdog** | `sept_watchdog.ps1` + `run_verify_watchdog.ps1` + 他 2 件 | M6-1 検証済み |

## 保留する変更

| 分割案 | 理由 |
|---|---|
| **C9 狐生成スクリプト** | SD.Next 未起動。実行は承認制。モデル切替は承認制 |
| `__pycache__/*.pyc`（2 件） | 生成物。採用しない |
| `*.zip`（5 件） | 保管候補。`SEPT_REPORT_20261228.zip` は今回作成分として棚卸し件数から分離 |

## アズに判断してほしい項目

1. **C1 Jane のテスト実行**: 今回 `cargo test` は未実行。コミット前に `cargo test -p nine-agent-core jane` を実行してよいか。
2. **C4 Mobile の `mobile.html` 再整形**: 579 行の差分が意図通りか（整形のみか、機能変更を含むか）。
3. **C8 文書の扱い**: マイルストーン v1〜v5 の履歴をすべてコミットするか、v5 のみにするか。
4. **C9 狐生成スクリプト**: SD.Next 起動後の実行可否と、使用モデル（`flux_dev` は使用禁止）。
5. **C11 Watchdog の再試験**: 指示により再試験は不要と判断したが、コミット前に `run_verify_watchdog.ps1` を再実行してよいか。

## 照合結果の要約

- **Jane**: `#[test]` 11 + `#[tokio::test]` 6 = **17 件**で v5 と一致。実行・合格件数は未確認。
- **M6-4**: mesh-qa は追跡済み 2 + 未追跡 5 = **7 ファイル**で一致。差分 2 件は未ステージ変更。
- **M6-1**: `sess_33237fcd52` は `turn_completed` で正常完了。再開要求 0 件。キャンセル二重検出の解消は別判定（未確認）。
- **SD.Next**: 到達不可・未起動。最後に確認したモデルは未確認。

## 実施しなかったこと

既存ファイルの編集、ステージ操作、stash、破棄、コミット、マージ、push は行っていない。Agent、Core、Watchdog、承認設定の変更も行っていない。次のマイルストーンには自動で進んでいない。

## 添付

- `classification.md` — 全パス分類表、分割順と依存関係、既にコミット済みの先行分
- `reconciliation.md` — 照合結果（Jane / M6-4 / M6-1 / SD.Next）
- `evidence.txt` — 根拠となる短い出力（git status / diff --stat / ログ抜粋）
