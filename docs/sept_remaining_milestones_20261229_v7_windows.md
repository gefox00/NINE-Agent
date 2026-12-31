# 残り作業マイルストーン統合版 v7 — Windows 前提リプランニング（2026-12-29）

> 作成: Sept（セプト）／実測ベース。v6（`docs/sept_remaining_milestones_20261229_v6.md`）の更新版。
> 本ドキュメントは計画のみで、コミット／プッシュ／モデル切替は未実施。
> **前提の変更**: 実行環境は Windows 11（PowerShell）のみ。Linux/macOS 互換のための抽象化は行わず、Windows API（`windows-sys`）と `taskkill /F /T` を第一級手段として設計する。`#[cfg(windows)]` 分岐は「フォールバック」ではなく主経路。

## 1. 実測スナップショット（2026-12-31 大晦日・大掃除後再計測）

| 項目 | 実測値 |
|---|---|
| ブランチ | `feat/organic-modeling-backends`（`origin` に対して **ahead 9**） |
| 未コミット | 変更 14 ファイル（`Cargo.toml`、`crates/nine-agent-core/src/lib.rs`、`crates/nine-context/src/lib.rs`、`crates/nine-tools/src/{analyzers,blender_tools,browser_tools,creative_tools,git_tools,lib,mcp_client,modeling_router,pcuse_tools,shell_tools,web_search}.rs`）＋未追跡 14 エントリ（`crates/nine-tools/src/proc_tree.rs`、`docs/mockups/`、`docs/nine_mascot_spec_v1.md`、`docs/sept_discord_mockup.md`、本ドキュメント、`scripts/check_job_{assign,membership}.ps1`、`scripts/check_job_suspended.py`、`scripts/measure_nine_refs.py`、`scripts/w3_patch_{browser,jobobjects,proc_tree,proc_tree2}.py`、`skills/procedural-character-modeling/scripts/generate_nine.py`）。合計 28 エントリ。2026-12-31 大掃除でテスト出力残骸 8 件（`.sept_test_*` 6・`.sept_tmp_inspect_7372.py`・`scripts/job_test_out.txt`）を削除済み（§10） |
| Windows 依存 | `windows-sys 0.59` に `Win32_System_JobObjects` 追加済み（W3）。`Win32_Foundation` / `Win32_UI_*` / `Win32_System_Memory` / `Win32_System_Threading` も使用 |
| プロセス管理の現状 | W1 実装済み（未コミット）: `proc_tree.rs` に `kill_process_tree` / `reap_child_tree` / `JobGuard` を新設し、全 8 経路（`shell_tools` / `blender_tools` / `creative_tools` / `git_tools` / `mcp_client` / `modeling_router` / `pcuse_tools` / `web_search`）に適用。`analyzers.rs:57` のインライン実装も共通関数へ置換。W3: `JobGuard`（`KILL_ON_JOB_CLOSE`）を `browser_tools`・`mcp_client`・`blender_tools` に配線済みだが実測検証失敗・原因調査中（§3 W3・§7） |
| ブラウザ | W2 実装済み（未コミット）: `browser_tools.rs:138` に `kill_on_drop(true)`、`:212` に `reap_child_tree` フォールバック、`:216-224` にプロファイル削除の再試行（1 回・500ms 遅延、最終失敗は `tracing::error!`）。Job Object 適用は W3 で配線済み・実測未合格 |
| `analyzers.rs` の 3 箇所（842 / 1224 / 1487） | すべて `run_command_with_timeout` 経由で `taskkill /F /T` 対象（P3 は解消済みと確認） |

### 禁止・承認制（変更なし）

- `flux_dev` の使用禁止は **2026-12-29 に解禁**（メモリ #15・`docs/m7_2_download_request_prompt_20261229.md:41`）。SD.Next のモデル切替自体は**承認制**（勝手に `sd_model_checkpoint` を変更しない）。RealVisXL V5.0 fp16 のダウンロードは承認済み（2026-12-29）。
- コミット／プッシュは**承認待ち**。
- 狐モデリングは開発目標から除外（2026-12-30 指示）。M6-3 / M7-3 は本計画から削除。

## 2. Windows 前提の設計原則

1. **プロセスツリー殺害は `taskkill /F /T /PID` を標準**。`kill_on_drop(true)` は「親プロセスの即時終了」用であり、孫プロセス（PowerShell が spawn した `cargo` / `npm` / Blender の子プロセス等）は殺さない。タイムアウト・キャンセル・異常終了の全経路で `taskkill /T` を呼ぶ。
2. **Job Object を長期プロセス（ブラウザ・MCP サーバー・Blender）に採用**。`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` を設定し、親プロセスの異常終了時にも OS がツリーごと回収する。`windows-sys` に `Win32_System_JobObjects` を追加する（現状未追加）。
3. **PowerShell は `-NoProfile -NonInteractive` のまま**（`shell_tools.rs:94`）。`CREATE_NEW_PROCESS_GROUP` は Ctrl+C 伝播の制御にのみ使い、殺害は `taskkill /T` に一本化する。
4. **メモリ上限は Windows のワーキングセット観点で設定**。`governor` の RAM/VRAM 判定は既存のまま。コレクション上限は「エントリ数」ではなく「保持バイト数」でも上限を設ける（チェックポイントはファイル全文保持のため）。
5. **テストは Windows 実機のみ**。`#[cfg(windows)]` テストで `taskkill /T` のツリー殺害を実測し、CI 相当の検証は `cargo test --workspace`（Windows）＋ `scripts/run_benchmarks.ps1 -Mode mock`。

## 3. マイルストーン（Windows 前提）

| ID | 作業 | 前提・完了条件 | 状態 |
|---|---|---|---|
| **W1** | プロセスツリー殺害の共通化 | `nine-tools` に `kill_process_tree(pid)`（`taskkill /F /T /PID`、失敗時は `TerminateProcess` フォールバック）を新設し、`shell_tools` / `blender_tools` / `creative_tools` / `git_tools` / `mcp_client` / `modeling_router` / `pcuse_tools` / `web_search` のタイムアウト・キャンセル経路に適用。`analyzers.rs:57` のインライン実装を共通関数へ置換 | **実装済み（未コミット）** — `proc_tree.rs` 新設、`analyzers.rs:57` 置換、全 8 経路に `reap_child_tree` 適用。検証: `cargo test -p nine-tools proc_tree` 4 passed（孫回収・親のみ kill 再現・AlreadyExited・大量同時出力）、clippy クリーン |
| **W2** | ブラウザ孤児化の解消 | `browser_tools.rs` に `kill_on_drop(true)` 追加＋`close()` の `wait()` タイムアウト後に `taskkill /T` フォールバック＋プロファイル削除の再試行（1 回、500ms 遅延）。Job Object 適用は W3 で | **実装済み（未コミット）** — `browser_tools.rs:138` `kill_on_drop`、`:212` `reap_child_tree`、`:216-224` 削除再試行（最終失敗は `tracing::error!` で記録）。検証: `cargo test -p nine-tools`（W1 仕上げ後） |
| **W3** | Job Object 導入 | `windows-sys` に `Win32_System_JobObjects` 追加。ブラウザ・MCP・Blender の spawn 直後に Job へ割り当て、`KILL_ON_JOB_CLOSE` 設定。親プロセス異常終了時のツリー回収を実測テストで確認 | **不合格・未検証（2026-12-31 再監査）** — `proc_tree::JobGuard`（`KILL_ON_JOB_CLOSE`）を `browser_tools`・`mcp_client`・`blender_tools` に配線済みだが、親異常終了時のツリー回収は実測未確認。`AssignProcessToJobObject` がエラー 5 のまま。誤った `0x0000_0008`（`JOB_OBJECT_LIMIT_ACTIVE_PROCESS`、NESTED ではない）を除去し `KILL_ON_JOB_CLOSE` 単独で再測定したがエラー 5 は解消せず。早期 return によるスキップを panic（UNVERIFIED）に変更。検証: `cargo test -p nine-tools` 37 passed / 1 failed / 2 ignored、clippy クリーン。W4 保留 |
| **W4** | Hive 無限ループ解消 | `hive/runtime.rs:921-960` の 25ms ポーリングにキャンセルチェック追加＋指数バックオフ（25ms→最大 1s）。`scheduler.rs:186-227` の permit 解放保証（`Drop` で `notify`）をテストで固定 | 未着手 |
| **W5** | メモリ上限 | `CheckpointStack`（`nine-tools/src/lib.rs:89`）に容量上限（件数＋総バイト数、古いものから切り捨て、SQLite 側も `checkpoint_delete`）。`hive/dag.rs:119` `history` と `hive/runtime.rs:492` `state_history` に上限。`lib.rs:1055` `deleted_sessions` に容量上限。`sept_routes.rs:391` `analysis_jobs` に TTL/容量上限 | 未着手 |
| **W6** | ハング上限の見直し | `nine-core-client/src/lib.rs:275` の全体タイムアウト 600s を SSE ストリーム用に分離（アイドルタイムアウト 60s＋全体上限維持）。`leisure/runtime.rs:150` の `run_leisure` に grace 後の強制終了（`taskkill /T` 経由） | 未着手 |
| **W7** | 未コミット棚卸し・コミット | 2 変更ファイル＋11 未追跡を分類（`.sept_test_*` は削除候補、`docs/mockups/` 等は保留）。承認後にコミット | 承認待ち |
| **W8** | Jane 統合 E2E | W7 完了後、Jane を統合した E2E を実施 | 未着手 |

## 4. 推奨実行順

1. **W1**（共通化）→ **W2**（ブラウザ）→ **W3**（Job Object）— プロセス孤児の芋づるを一気に潰す。
2. **W4**（Hive ループ）→ **W5**（メモリ上限）→ **W6**（ハング上限）。
3. **W7**（棚卸し・コミット、承認後）→ **W8**（Jane E2E）。

## 5. 未実施事項の明示

- コミット／プッシュ: **未実施**（ahead 9、未コミット 28 エントリ — 観測時点: 2026-12-31 大晦日・大掃除後の `git_status`）
- SD.Next モデル切替: **未実施**（承認制）
- W1・W2: **実装済み（未コミット）**。W3: **不合格・未検証（2026-12-31 再監査）**。W4〜W6: 未実施（W4 保留）
- 狐モデリング: 開発目標から除外（2026-12-30 指示）。M6-3 / M7-3 は削除済み。

## 7. W3 実測検証の時系列記録（2026-12-31）

個別の事象を時系列で記録する。Core 停止と W3 検証作業の因果関係は**未確定**であり、現在の `ready` 確認を過去の無停止の証拠として使用しない。

1. **Rust テスト失敗** — `cargo test -p nine-tools --lib proc_tree`: 5 passed / 1 failed。`spawn_suspended_job_drop_kills_parent_and_grandchild` が `proc_tree.rs:470` で `JobGuard::assign_suspended must succeed` の panic。失敗箇所（`OpenProcess` / `AssignProcessToJobObject` / `SetInformationJobObject`）は未計測。
2. **Python 検証スクリプトのエラー（1）** — `scripts/check_job_suspended.py` 初版: `ctypes.wintypes` に `STARTUPINFO` が無い `AttributeError`。構造体を自前定義して再実行。
3. **Python 検証スクリプトのエラー（2）** — `SetInformationJobObject` Extended（class 9）err 24、Basic（class 2）err 87。Python 側 `JOBOBJECT_BASIC_LIMIT_INFORMATION` の `MinimumWorkingSetSize`/`MaximumWorkingSetSize` を `uint`（4バイト）で定義したレイアウト誤り（サイズ 64）が主因の可能性。`AssignProcessToJobObject` 自体は成功。
4. **Python 検証スクリプトのエラー（3）** — 割当前に `SetInformation` を呼ぶ順序変更版で `NameError: JOBOBJECT_BASIC_LIMIT_INFORMATION is not defined`（クラス定義を削除した編集ミス）。`scripts/job_test_out.txt`（14:07:58）はこの実行の残骸であり、ハング実行の PID・出力は残存記録に残っていない。
5. **ハング** — 順序変更版の実行が 60 秒・90 秒タイムアウト（`run_command` による強制終了）。原因未特定。
6. **強制回収（インシデント）** — `taskkill /F /IM cmd.exe /T` と `taskkill /F /IM python.exe /T` の**イメージ名一括殺害**を実行。iCloud Native Messaging ヘルパー等を含む多数の無関係プロセスを巻き込んだ。対象 PID・プロセスツリーの個別記録は残存記録に残っていない。**NINE-Core は Python で起動しているため、今回の一括終了を Core 停止の最有力原因候補として記録する。ただし因果関係は未確定とする。** 再試験では専用テストプロセスの PID のみを対象とし、稼働中の Core・Agent を巻き込まない構成を確認すること。
7. **Core 接続断** — 検証作業中に Core がオフラインとなり、推論 API への接続に失敗した。その後、Owner が手動で再起動した。Core 停止と W3 検証作業の因果関係は**未確定**。再起動後の `nine_core_status` で `ready` を確認したが、これは過去の無停止の証拠ではない。

## 8. 自律実行時の禁止事項（2026-12-31 インシデントより）

- **イメージ名によるプロセス一括終了**（`taskkill /F /IM <image> /T` 等）を禁止する。
- **所有権を確認できないプロセスの終了**を禁止する。
- **Core・Agent および無関係な外部プロセスの終了**を禁止する。
- テストプロセスは生成時のプロセスハンドルを保持し、所有権を確認した対象だけを回収すること。PID 再利用にも注意すること（PID だけでなくハンドル／生成時刻で同一性を確認する）。

## 9. W3 再試験手順（2026-12-31 指示）— 完了

1. **まず子プロセスを生成しない Job Object 単体試験**から開始する。各 Windows API の失敗直後に `GetLastError` を取得し、失敗 API 名・エラーコード・構造体サイズを記録すること。
2. 単体試験合格後に専用プロセスによるツリー回収試験へ進むこと。
3. W4 は引き続き保留する。

### 9-1. 再試験結果（2026-12-31）

- **失敗箇所の確定**: `AssignProcessToJobObject` がエラー 5（ERROR_ACCESS_DENIED）。原因は未確定（親 Job 所属の仮説は未検証）。`JOB_OBJECT_LIMIT_NESTED` という定数は SDK・windows-sys・公式ドキュメントに存在せず、`0x0000_0008` は `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`。`KILL_ON_JOB_CLOSE` 単独で再測定してもエラー 5 は解消せず。
- **修正**: `assign_suspended` の呼び出し順序を `SetInformationJobObject`（`KILL_ON_JOB_CLOSE` 設定）→ `AssignProcessToJobObject` に変更し、各失敗箇所で `GetLastError` を記録する診断を追加。誤った `0x0000_0008` を除去し `KILL_ON_JOB_CLOSE` 単独化。早期 return によるスキップを撤去し、`JobGuard` が得られなかった場合は `panic!("UNVERIFIED: ...")` するように変更。
- **実測（再監査訂正）**: `cargo test -p nine-tools` 37 passed / 1 failed / 2 ignored（失敗は UNVERIFIED テストのみ）、`cargo clippy -p nine-tools --all-targets -- -D warnings` クリーン。**W3 は不合格・未検証、W4 は保留。**

## 10. 大掃除記録（2026-12-31 大晦日）

- **削除（8件・確実にゴミ）**: `.sept_test_out*.txt` / `.sept_test_err*.txt`（6件）、`.sept_tmp_inspect_7372.py`、`scripts/job_test_out.txt`。`git status` で削除を確認。未追跡 31 → 23 エントリ（変更ファイル 14 件含め合計 28 エントリ）。
- **残置（消してはいけない）**: `crates/nine-tools/src/proc_tree.rs`（W1〜W3 成果物）、W3 切り分け証拠（`scripts/check_job_*.ps1` / `check_job_suspended.py` / `w3_patch_*.py`）、ドキュメント類（本ドキュメント・`docs/nine_mascot_spec_v1.md`・`docs/sept_discord_mockup.md`・`docs/mockups/`）、`scripts/measure_nine_refs.py`、`skills/procedural-character-modeling/scripts/generate_nine.py`。
- **未決の掃除候補**: `scripts/__pycache__/`（再生成される無害キャッシュ）、`scripts/gen_gray_fox*.py`（5件・狐モデリング除外済みだが既存ファイルとして残置。完全撤去は別判断）。
- **実施範囲**: ドキュメント手入れのみ。コード変更・テスト実行・コミット／プッシュは未実施。

## 6. 残存課題（未検証事項）

- **drain タスク残留（未検証）**: `await_drain_bounded` はタイムアウト時に `JoinHandle` を破棄するが、drain タスク自体は子プロセス回収後の EOF で自然終了する設計。回収失敗時に drain タスクが残留する可能性は未検証。
- **Docker 内部プロセスの回収（未検証）**: `docker exec` のキャンセル経路は `is_tree_killed()`（厳格判定）でツリー回収を確認するが、コンテナ内部のプロセスがホスト側 `taskkill /T` の対象外であるため、回収保証は未検証。
