# M6-1 Watchdog ライブ E2E 検証報告（2026-12-29）

## 判定

**合格（ライブ実証済み）** — 正常完了と、キャンセル後の自動再開の両方を実通信で確認した。

## 実行した版（ハッシュ）

| ファイル | SHA256 |
|---|---|
| `scripts/sept_watchdog.ps1` | `5F200FE26C88CA300CE8DC23E7D3FAED9E5163CF61463B410C406A7B41942E91` |
| `scripts/run_verify_watchdog.ps1` | `E235E1F9C3DB1E0DD787FAC1485F5872D90E76ED4600AA47B96A0A150F44BB62` |

- 実行したバイナリ: `target/release/nine-agent.exe`（最終更新 2026-12-28 17:40:55、既存ビルドを `-SkipBuild` で使用。今回の検証ではビルドし直していない）。
- 検証用サーバーは 127.0.0.1:9197 で起動し、終了後にランナーのパスチェック（`$p.Path -like "*$Root*"`）を通過した PID のみ停止した。検証終了時点で 9197 は停止中、9191（NINE-Core）は応答中（HTTP 200）。

## 証跡 1: DryRun（判定ロジック）

- コマンド: `sept_watchdog.ps1 -SessionId dryrun-proof -DryRun -MockEventsPath .\.nine-agent\watchdog_mock_resume.json -PollSeconds 1 -MaxResumes 8 -MaxMinutes 2`
- 終了コード: **0**
- ログ: `.nine-agent/watchdog_dryrun_proof.log`
- 結果: `turn_incomplete` → Resume #1、`turn_cancelled` → Resume #2、`persistence_failed` → Resume #3 をいずれも検出し、最後に `turn_completed` で正常終了。

## 証跡 2: ライブ正常完了

- コマンド: `run_verify_watchdog.ps1 -SkipBuild -Prompt "Reply with exactly: WATCHDOG-LIVE-OK" -MaxResumes 3 -MaxMinutes 3 -PollSeconds 2`
- 終了コード: **0**（Watchdog exit 0、ランナー exit 0）
- セッション: `sess_068d7f4188`、サーバー PID 40832
- ログ: `.nine-agent/watchdog_live_proof.log`
- 結果: seq 1〜18 を受信し `turn_completed` で終了。再開要求 0 件。

## 証跡 3: ライブ自動再開（キャンセル誘発）

- 手順: 9197 を起動 → セッション `sess_29c2c3a376` を作成 → 長文生成プロンプトを WS 送信 → 6 秒後に `POST /api/sessions/{id}/cancel`（応答 `{"cancelled":true,"ok":true}`）→ Watchdog を起動。
- ログ: `.nine-agent/watchdog_live_resume_proof.log`
- 結果（実測）:
  - seq=42 `turn_cancelled` を検出
  - `Resume #1/3 (turn_cancelled)`
  - `POST /api/sessions/sess_29c2c3a376/resume -> HTTP 200`
  - `WS resume sent to session sess_29c2c3a376`
  - 再開後のターンが実際に進行（seq 43 以降に `reasoning_delta` / `tool_call_*` 等）
  - 再開後のターンが `approval_required`（`run_command`）に達した時点で Watchdog は自動承認せず停止（設計どおり）

## 備考

- `turn_incomplete` / `persistence_failed` のライブ誘発は行っていない（DryRun で判定ロジックのみ確認）。再開経路自体は `turn_cancelled` で実証済み。
- 検証用に作成したファイル: `.nine-agent/watchdog_mock_resume.json`、`.nine-agent/watchdog_dryrun_proof.log`、`.nine-agent/watchdog_live_proof.log`、`.nine-agent/watchdog_live_resume_proof.log`。いずれも `.nine-agent/` 配下の検証成果物で、ソース変更ではない。
- ソースファイルの変更・コミット・マージ・push は未実施。
