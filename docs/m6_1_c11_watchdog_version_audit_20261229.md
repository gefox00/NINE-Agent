# M6-1 C11｜Watchdog 版照合（読み取り専用）

- 対象セッション: `sess_29c2c3a376`
- 実施: セッションへの入力・承認、実通信、サービス／プロセス操作、ソース修正、Git 変更、復元は行っていない。
- 秘密情報・個人パス・プロンプト本文・コマンド／引数の原文は記録しない。

## 1. 添付ログの実測（`.nine-agent/watchdog_live_resume_proof.log`）

| 項目 | 件数／内容 |
|---|---|
| `tool_call_started` | 12 |
| `tool_call_completed` | 11 |
| `approval_required` | 1（seq 277、07:56:37、ツール名 `run_command` のみ記録） |
| `turn_started` | 2（seq 3、44） |
| `turn_cancelled` | 1（seq 42） |
| `turn_completed` | 0 |
| `Resume #` | 1（`Resume #1/3 (turn_cancelled)`、07:56:08） |

- 完了 11 件のツール名・成否・読み取り／書き込み／外部実行の区分は、ログにイベント種別のみで**判定不能（不明）**。承認待ち 1 件は別枠。
- 対象作業領域・保存先が本番と共用だったかは、対象 ID のみで確認できる記録から**不明**（既存 DB 照合 `docs/m6_1_c11_db_audit_20261229.md` と一致）。
- 変更の疑いがあっても自動で戻していない。

## 2. 版の照合（サイズ／SHA-256）

| 版 | `sept_watchdog.ps1` | `run_verify_watchdog.ps1` |
|---|---|---|
| 現行 `scripts/` | 12966 / `5F200FE26C88CA300CE8DC23E7D3FAED9E5163CF61463B410C406A7B41942E91` | 8137 / `E235E1F9C3DB1E0DD787FAC1485F5872D90E76ED4600AA47B96A0A150F44BB62` |
| `SEPT_WATCHDOG_001_FINAL` | 16905 / `8E12225ED9E329CBF1D1EBB14D767A4A7630269E885A25470B5B0328B43C9D2E` | 8137 / 同上 |
| `worktrees/watchdog-001`（隔離コピー） | 17955 / `3E4B32AB827F690EDC163F15222084FA677AAD03229A886221480A7AC8768F05` | 8137 / 同上 |
| `bundle_sept_report_20261227`（v1） | 12575 / `9588894A40D7B52C3D80109F51B0B55520B789CD5BF092CC3D363360906AC67C` | 8137 / 同上 |

- ランナー `run_verify_watchdog.ps1` は全版同一。差分は本体のみ。

## 3. ソース照合（本体）

| 観点 | 現行 | FINAL | 隔離コピー |
|---|---|---|---|
| 初回ポーリングの過去イベント除外 | なし（`LastSeq=0` から全件処理、267 行） | なし | **あり**（`BaselineSet`、326–337 行：初回は `latest_seq` でカーソルを進め処理をスキップ） |
| 取消・保存失敗・未完了の再開 | `turn_incomplete`／`turn_cancelled`／`persistence_failed` で再開（295 行） | 同上＋`error` | 同上＋`error` |
| `turn_state_changed` の失敗状態 | 進捗扱い（default 分岐） | `failed`／`interrupted`／`cancelled`／`incomplete_response` で再開（348–358 行） | 同上（362–372 行） |
| 二重通知対策 | セッション単位の単一フライトロックのみ（218 行） | 同上 | 同上 |
| 終了対象の識別 | `turn_completed` で即 exit 0（287 行） | 同上 | 同上（ただし初回ベースライン除外により過去の完了は対象外） |
| 疎通不能・無進捗 | `StallSeconds` 経過で再開（253–261、311–316 行） | 同上 | 同上 |

## 4. 判定

- 現行版は初回ポーリングで過去イベントを除外しないため、過去の `turn_completed` で誤って exit 0 する経路が残る。隔離コピー版のみベースライン除外を持つ。
- 取消・保存失敗・未完了・疎通不能・無進捗での再開は全版に存在する。添付ログの再開 1 回は `turn_cancelled` 起因で、現行版の挙動と一致する。
- 二重通知抑止は単一フライトロックのみで、イベント単位の重複抑止はどの版にもない。
- 版名だけで採用しない。**隔離コピー版が過去イベント除外の観点で最も進んでいる**が、現行版への反映は未実施（本照合では変更していない）。
